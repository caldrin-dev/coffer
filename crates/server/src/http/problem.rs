//! `application/problem+json` error bodies (RFC 9457).

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use coffer_domain::policy::{Denied, DenyReason};
use serde::Serialize;
use utoipa::{IntoResponses, ToSchema};

pub use super::outcome::Outcome;
use super::outcome::{is_unsaid, look_first_after};
use crate::auth::{AuthError, denied_message};
use crate::statement::{Code, ReadError};

/// Who can change what a token may do. Its scope is fixed, hence the new one.
const TOKEN_HELP: &str = "The member who made this token can change what it may do, or make a \
    new one, on coffer's Account page; an admin can change it too. Tell the person that; don't \
    look for another way.";

/// A stable, machine-readable error code. The problem's `type` is
/// `urn:coffer:problem:<code>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    Unauthenticated,
    Forbidden,
    CsrfInvalid,
    CrossOrigin,
    NotFound,
    MethodNotAllowed,
    Invalid,
    InvalidCursor,
    Conflict,
    /// A merge would discard the duplicate's user state, and the request
    /// did not ask to.
    MergeConflict,
    /// An agent would change or take back what a member said of a bill themselves.
    AnsweredByMember,
    InviteUnusable,
    CeremonyExpired,
    Busy,
    PasskeyRejected,
    /// The `Idempotency-Key` was used before for a different request.
    IdempotencyKeyReuse,
    /// A request with this `Idempotency-Key` is still being performed.
    IdempotencyInProgress,
    /// The data provider failed or refused the request.
    ProviderError,
    /// The provider refuses the connection's credentials: reconnect it.
    ReauthRequired,
    /// The setup token is malformed, names a host coffer may not contact,
    /// or was refused by the provider.
    SetupTokenInvalid,
    /// Too many syncs of this connection; `Retry-After` says when to retry.
    SyncRateLimited,
    /// A sync of this connection is already queued or running.
    SyncInProgress,
    /// The provider account's currency is not the account's, or is not a
    /// supported ISO 4217 currency.
    CurrencyMismatch,
    /// A rate entered by hand is over 1.5 times from a published one nearby, or looks like its
    /// inverse; `detail` says both. `confirm_unusual` keeps it.
    UnusualRate,
    /// The request's body took too long to arrive. Nothing was done.
    RequestTimeout,
    /// This token, app or browser session has too many requests in progress. Nothing was done.
    RateLimited,
    /// A card statement's file can't be read; `reason`, `column` and `line` say why. Nothing
    /// was done.
    StatementRefused,
    Internal,
}

impl ProblemCode {
    /// The code as it appears in a problem body.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StatementRefused => "statement_refused",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::CsrfInvalid => "csrf_invalid",
            Self::CrossOrigin => "cross_origin",
            Self::NotFound => "not_found",
            Self::MethodNotAllowed => "method_not_allowed",
            Self::Invalid => "invalid",
            Self::InvalidCursor => "invalid_cursor",
            Self::Conflict => "conflict",
            Self::MergeConflict => "merge_conflict",
            Self::AnsweredByMember => "answered_by_member",
            Self::InviteUnusable => "invite_unusable",
            Self::CeremonyExpired => "ceremony_expired",
            Self::Busy => "busy",
            Self::PasskeyRejected => "passkey_rejected",
            Self::IdempotencyKeyReuse => "idempotency_key_reuse",
            Self::IdempotencyInProgress => "idempotency_in_progress",
            Self::ProviderError => "provider_error",
            Self::ReauthRequired => "reauth_required",
            Self::SetupTokenInvalid => "setup_token_invalid",
            Self::SyncRateLimited => "sync_rate_limited",
            Self::SyncInProgress => "sync_in_progress",
            Self::CurrencyMismatch => "currency_mismatch",
            Self::UnusualRate => "unusual_rate",
            Self::RequestTimeout => "request_timeout",
            Self::RateLimited => "rate_limited",
            Self::Internal => "internal",
        }
    }
}

/// An error, as every API operation reports it (RFC 9457).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProblemBody {
    /// `urn:coffer:problem:<code>`.
    pub r#type: String,
    /// A short, human-readable summary of the kind of problem.
    pub title: String,
    /// The HTTP status code.
    pub status: u16,
    pub code: ProblemCode,
    /// A human-readable explanation of this occurrence. Never echoes input
    /// or a credential, but for the rate `unusual_rate` has to compare, once it has
    /// been read as a valid rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Who can change what the token may do, to tell the person asking. Only some refusals
    /// for the token's own rights carry it: see the agent guide. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// Whole seconds to wait before retrying, the same number as `Retry-After`. Absent
    /// when there is no wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u32>,
    /// What became of the change asked for: `not_started` when nothing was done, so the same
    /// request can be sent again; `unknown` when it may have been made, or part of it. Absent
    /// from an ordinary refusal, such as a 404 or a 422, and from the failure of a read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// What has changed since the revision you sent for it: read each again and decide again.
    /// Only the 409 `conflict` of an operation that takes a revision has it, when that was why,
    /// and it is never empty. A batch lists the first that changed, and there may be others; a
    /// merge lists both transactions if both did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale: Option<Vec<StaleThing>>,
    /// Why a card statement's file was refused. Only `statement_refused` has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Code>,
    /// The column of the file at fault, by the name an Apple Card export gives it. Only
    /// `statement_refused` has it, when one column is at fault.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    /// The line of the file at fault, the header being line 1 as a rule. Only
    /// `statement_refused` has it, when one line is at fault.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

/// One thing that has changed since the revision sent for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct StaleThing {
    pub kind: StaleKind,
    /// Its id, written as every answer writes it.
    pub id: String,
}

impl StaleThing {
    pub(crate) fn new(kind: StaleKind, id: &impl std::fmt::Display) -> Self {
        Self {
            kind,
            id: id.to_string(),
        }
    }
}

/// What kind of thing changed. More may be added: read one you don't know as something to
/// read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StaleKind {
    Transaction,
    /// A planned item's bills, what was said of them, or whom they pay.
    PlanItem,
}

/// The errors any authenticated operation may answer, for its OpenAPI
/// `responses`. Never constructed: handlers return [`Problem`].
#[derive(IntoResponses)]
pub enum CommonProblems {
    /// The request is malformed: an invalid parameter, body or cursor.
    #[response(status = 400, content_type = "application/problem+json")]
    BadRequest(ProblemBody),
    /// The bearer token is missing, unknown, expired or of a disabled member.
    #[response(status = 401, content_type = "application/problem+json")]
    Unauthenticated(ProblemBody),
    /// The token's scope or the member's role does not allow the operation.
    #[response(status = 403, content_type = "application/problem+json")]
    Forbidden(ProblemBody),
    /// No such resource, or no such route.
    #[response(status = 404, content_type = "application/problem+json")]
    NotFound(ProblemBody),
    /// The route does not accept this method; `Allow` lists those it does.
    #[response(status = 405, content_type = "application/problem+json")]
    MethodNotAllowed(ProblemBody),
    /// A submitted value is not acceptable.
    #[response(status = 422, content_type = "application/problem+json")]
    Unprocessable(ProblemBody),
    /// The server failed.
    #[response(status = 500, content_type = "application/problem+json")]
    Internal(ProblemBody),
}

/// The answer to a body that came too late, which the API's router adds to the `responses`
/// of every operation that takes one. Never constructed: `late_body` returns [`Problem`].
#[derive(IntoResponses)]
pub enum LateBodyProblem {
    /// `request_timeout`: the request's body took too long to arrive. Nothing was done.
    #[response(status = 408, content_type = "application/problem+json")]
    Late(ProblemBody),
}

/// The answers to a request that didn't get its places, which the API's router adds to the
/// `responses` of every operation that takes any. Never constructed: `http::places` returns
/// [`Problem`].
#[derive(IntoResponses)]
pub enum PlacesProblem {
    /// `rate_limited`: this token already has 32 requests in progress. Nothing was done: send it
    /// again once some have ended.
    #[response(
        status = 429,
        content_type = "application/problem+json",
        headers(("Retry-After" = u32, description = "Whole seconds to wait."))
    )]
    TooMany(ProblemBody),
    /// `busy` with `outcome` `not_started`: other requests left this one no place to run for 25
    /// seconds. Nothing was done: send it again after `Retry-After`.
    #[response(
        status = 503,
        content_type = "application/problem+json",
        headers(("Retry-After" = u32, description = "Whole seconds to wait."))
    )]
    NoPlace(ProblemBody),
}

/// The answer of an operation the sync rate limits refuse, for its
/// OpenAPI `responses`. Never constructed: handlers return [`Problem`].
#[derive(IntoResponses)]
pub enum RateLimitedProblem {
    /// `sync_rate_limited`: the connection's limits allow no sync yet.
    #[response(
        status = 429,
        content_type = "application/problem+json",
        headers(("Retry-After" = u32, description = "Whole seconds until a sync is allowed."))
    )]
    RateLimited(ProblemBody),
}

/// Sets `Retry-After` to `seconds` on `headers`: the one way every
/// response, JSON or page, says when to retry.
pub(crate) fn set_retry_after(headers: &mut HeaderMap, seconds: u32) {
    headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
}

/// An HTTP error. Neither field ever carries a presented credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub status: StatusCode,
    /// Stable machine-readable code.
    pub code: ProblemCode,
    pub title: String,
    pub detail: Option<String>,
    /// Who can allow what was refused, for API clients: a page doesn't show it.
    pub help: Option<&'static str>,
    /// Seconds after which a retry may succeed, sent as `Retry-After`.
    pub retry_after: Option<u32>,
    /// What became of the change asked for, when that is known to be said.
    pub outcome: Option<Outcome>,
    /// What has changed since the revisions sent, for API clients: a page doesn't show it.
    pub stale: Option<Vec<StaleThing>>,
    /// What is wrong with a card statement's file. It holds nothing of the file. Boxed, since every
    /// handler's answer has room for a problem.
    pub statement: Option<Box<ReadError>>,
}

impl Problem {
    /// A problem with no detail.
    #[must_use]
    pub fn new(status: StatusCode, code: ProblemCode, title: &str) -> Self {
        Self {
            status,
            code,
            title: title.to_owned(),
            detail: None,
            help: None,
            retry_after: None,
            outcome: None,
            stale: None,
            statement: None,
        }
    }

    /// This problem saying what is wrong with a card statement's file.
    #[must_use]
    pub(crate) fn with_statement(mut self, error: ReadError) -> Self {
        self.statement = Some(Box::new(error));
        self
    }

    /// This problem as the refusal of a change decided on older revisions of `things`.
    #[must_use]
    pub(crate) fn with_stale(mut self, things: Vec<StaleThing>) -> Self {
        self.stale = Some(things);
        self
    }

    /// This problem saying what became of the change asked for. [`Outcome::NotStarted`] only
    /// where nothing was changed whatever happened before: a caller may enter it twice otherwise.
    #[must_use]
    pub(crate) fn with_outcome(mut self, outcome: Outcome) -> Self {
        self.outcome = Some(outcome);
        self
    }

    /// This problem as the answer to a change of which part was made before it arose, whatever
    /// its status.
    #[must_use]
    pub(crate) fn partly_done(mut self) -> Self {
        self.outcome = Some(Outcome::Unknown);
        self.detail = Some(look_first_after(self.detail.as_deref()));
        self
    }

    /// This problem as the answer to a change: a failure of the server's that doesn't say its
    /// outcome may have come after the change was made.
    #[must_use]
    pub(super) fn of_a_change(mut self) -> Self {
        if is_unsaid(self.status, self.outcome) {
            self.outcome = Some(Outcome::Unknown);
            self.detail = Some(look_first_after(self.detail.as_deref()));
        }
        self
    }

    /// This problem saying who can give the token what it lacks. The words are fixed, so they
    /// say nothing of any member or account.
    #[must_use]
    pub(crate) fn with_token_help(mut self) -> Self {
        self.help = Some(TOKEN_HELP);
        self
    }

    /// This problem with `detail`, a human-readable explanation that is
    /// safe to show the requester: never input, a credential or internals.
    #[must_use]
    pub fn with_detail(mut self, detail: String) -> Self {
        self.detail = Some(detail);
        self
    }

    /// This problem with a `Retry-After` of `seconds`.
    #[must_use]
    pub fn with_retry_after(mut self, seconds: u32) -> Self {
        self.retry_after = Some(seconds);
        self
    }

    /// The credential is missing, malformed or not accepted.
    #[must_use]
    pub fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ProblemCode::Unauthenticated,
            "Authentication required",
        )
    }

    /// The request is malformed; `detail` says which part, never echoing it.
    #[must_use]
    pub fn invalid_request(detail: &str) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            ProblemCode::Invalid,
            "Invalid request",
        )
        .with_detail(detail.to_owned())
    }

    /// No such resource or route.
    #[must_use]
    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, ProblemCode::NotFound, "Not found")
    }

    /// The body every API client sees.
    #[must_use]
    pub fn body(&self) -> ProblemBody {
        let statement = self.statement.as_deref();
        ProblemBody {
            r#type: format!("urn:coffer:problem:{}", self.code.as_str()),
            title: self.title.clone(),
            status: self.status.as_u16(),
            code: self.code,
            detail: self.detail.clone(),
            help: self.help.map(str::to_owned),
            retry_after: self.retry_after,
            outcome: self.outcome,
            stale: self.stale.clone(),
            reason: statement.map(|error| error.code),
            column: statement.and_then(|error| error.column.map(str::to_owned)),
            line: statement.and_then(|error| error.line),
        }
    }
}

/// The single place a policy denial becomes an HTTP error. A hidden
/// account answers exactly like a missing resource, so its existence never
/// leaks; every other denial is 403 with the reason.
impl From<Denied> for Problem {
    fn from(denied: Denied) -> Self {
        let forbidden = || {
            Self::new(StatusCode::FORBIDDEN, ProblemCode::Forbidden, "Forbidden")
                .with_detail(denied_message(denied))
        };
        match denied.reason {
            DenyReason::AccountHidden => Self::not_found(),
            DenyReason::SessionRequired
            | DenyReason::AgentRequired
            | DenyReason::ScopeAboveRole
            | DenyReason::AccountLevel { .. }
            | DenyReason::SomeAccount { .. }
            | DenyReason::TwoAccounts { .. }
            | DenyReason::EveryAccount { .. } => forbidden(),
            DenyReason::InsufficientScope { .. } | DenyReason::Area { .. } => {
                forbidden().with_token_help()
            }
        }
    }
}

impl From<AuthError> for Problem {
    fn from(err: AuthError) -> Self {
        let message = err.to_string();
        match err {
            AuthError::Denied(denied) => Self::from(denied),
            AuthError::AppCodeRefused => Self::invalid_request(&message),
            AuthError::MemberDisabled => {
                Self::new(StatusCode::FORBIDDEN, ProblemCode::Forbidden, "Forbidden")
                    .with_detail(message)
            }
            AuthError::CsrfInvalid => Self::new(
                StatusCode::FORBIDDEN,
                ProblemCode::CsrfInvalid,
                "Request not verified",
            )
            .with_detail(message),
            AuthError::PasskeyCheckRequired => Self::new(
                StatusCode::FORBIDDEN,
                ProblemCode::Forbidden,
                "Passkey needed",
            )
            .with_detail(message),
            AuthError::Unauthenticated | AuthError::LoginFailed => Self::unauthenticated(),
            AuthError::NotFound => Self::not_found(),
            AuthError::InviteInvalid | AuthError::InviteUsed => Self::new(
                StatusCode::GONE,
                ProblemCode::InviteUnusable,
                "Link unusable",
            )
            .with_detail(message),
            AuthError::UsernameTaken
            | AuthError::LastPasskey
            | AuthError::LastAdmin
            | AuthError::PasskeyAlreadyRegistered
            | AuthError::PasskeyPublic
            | AuthError::TokenInactive => {
                Self::new(StatusCode::CONFLICT, ProblemCode::Conflict, "Conflict")
                    .with_detail(message)
            }
            AuthError::CeremonyExpired => Self::new(
                StatusCode::BAD_REQUEST,
                ProblemCode::CeremonyExpired,
                "Passkey prompt expired",
            )
            .with_detail(message),
            AuthError::Busy => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                ProblemCode::Busy,
                "Too many passkey prompts",
            )
            .with_detail(message),
            AuthError::Invalid(_)
            | AuthError::InvalidGrants(_)
            | AuthError::InvalidAreas(_)
            | AuthError::UnknownGrantedAccount => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                ProblemCode::Invalid,
                "Invalid value",
            )
            .with_detail(message),
            AuthError::PasskeyRejected(ref source) => {
                tracing::warn!(error = ?source, "passkey response rejected");
                Self::new(
                    StatusCode::BAD_REQUEST,
                    ProblemCode::PasskeyRejected,
                    "Passkey rejected",
                )
                .with_detail(message)
            }
            AuthError::Webauthn(_) | AuthError::Store(_) | AuthError::Internal(_) => {
                tracing::error!(error = ?err, "request failed");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ProblemCode::Internal,
                    "Internal error",
                )
            }
        }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(self.body())).into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        if self.status == StatusCode::UNAUTHORIZED {
            headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(seconds) = self.retry_after {
            set_retry_after(headers, seconds);
        }
        if self.status.is_server_error() {
            // For `outcome::say_when_unknown`, which knows whether a change was asked for.
            response.extensions_mut().insert(self);
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use coffer_domain::policy::{AccountLevel, Action, Denied, DenyReason};

    use super::{Problem, ProblemCode};
    use crate::auth::AuthError;

    async fn response_bytes(problem: Problem) -> (StatusCode, Vec<(String, Vec<u8>)>, Vec<u8>) {
        let response = problem.into_response();
        let status = response.status();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
            .collect();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    /// A hidden account must be indistinguishable from a missing one.
    #[tokio::test]
    async fn hidden_account_problem_equals_not_found() {
        let not_found = Problem::from(AuthError::NotFound);
        for needed in [
            AccountLevel::Balances,
            AccountLevel::Transactions,
            AccountLevel::Write,
        ] {
            let denied = Denied {
                action: Action::AccessAccount { needed },
                reason: DenyReason::AccountHidden,
            };
            for hidden in [
                Problem::from(denied),
                Problem::from(AuthError::Denied(denied)),
            ] {
                assert_eq!(
                    serde_json::to_vec(&hidden.body()).unwrap(),
                    serde_json::to_vec(&not_found.body()).unwrap()
                );
                assert_eq!(
                    response_bytes(hidden).await,
                    response_bytes(not_found.clone()).await
                );
            }
        }
    }

    #[test]
    fn account_level_problem_is_forbidden_naming_the_level() {
        let problem = Problem::from(Denied {
            action: Action::AccessAccount {
                needed: AccountLevel::Transactions,
            },
            reason: DenyReason::AccountLevel {
                needed: AccountLevel::Transactions,
            },
        });
        assert_eq!(problem.status, StatusCode::FORBIDDEN);
        assert_eq!(problem.code, ProblemCode::Forbidden);
        assert_eq!(
            problem.detail.as_deref(),
            Some("this action needs transactions access to this account")
        );
    }

    #[test]
    fn codes_serialize_as_their_str() {
        for code in [
            ProblemCode::Unauthenticated,
            ProblemCode::Forbidden,
            ProblemCode::CsrfInvalid,
            ProblemCode::CrossOrigin,
            ProblemCode::NotFound,
            ProblemCode::MethodNotAllowed,
            ProblemCode::Invalid,
            ProblemCode::InvalidCursor,
            ProblemCode::Conflict,
            ProblemCode::MergeConflict,
            ProblemCode::InviteUnusable,
            ProblemCode::CeremonyExpired,
            ProblemCode::Busy,
            ProblemCode::PasskeyRejected,
            ProblemCode::IdempotencyKeyReuse,
            ProblemCode::IdempotencyInProgress,
            ProblemCode::ProviderError,
            ProblemCode::ReauthRequired,
            ProblemCode::SetupTokenInvalid,
            ProblemCode::SyncRateLimited,
            ProblemCode::SyncInProgress,
            ProblemCode::CurrencyMismatch,
            ProblemCode::Internal,
        ] {
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                serde_json::Value::from(code.as_str())
            );
        }
    }
}
