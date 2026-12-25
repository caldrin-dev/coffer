//! `/api/v1/provider-accounts`: the accounts connections report, and their
//! binding to coffer accounts.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use coffer_domain::accounts::{AccountKind, BelongsTo, LiquidityClass};
use coffer_domain::ids::{AccountId, ProviderAccountId};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::extract::{TypedJson, TypedPath, TypedQuery};
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem, ProblemBody};
use crate::ledger::accounts::assert_no_debug;
use crate::sync::connections::{
    BoundView, LinkedAccountView, NewLinkedAccountInput, ProviderAccountView, UnbindHistory,
    UnbindView,
};

/// The provider accounts the token may see.
#[derive(Debug, Serialize, ToSchema)]
pub struct ProviderAccountList {
    pub items: Vec<ProviderAccountView>,
}

/// Which provider accounts to list.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ProviderAccountListQuery {
    /// Only those not bound to an account (default `false`).
    pub unbound: Option<bool>,
}

/// One provider account.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
#[serde(deny_unknown_fields)]
pub struct ProviderAccountPath {
    /// The provider account's id.
    pub provider_account_id: ProviderAccountId,
}

/// The account to bind a provider account to.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BindRequest {
    /// An open account in the provider account's currency.
    pub account: AccountId,
}

/// The account to unbind a provider account from.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UnbindRequest {
    /// The account it is bound to now, as `previewUnbindProviderAccount` gave it: the unbind is
    /// refused if it was bound to another one since.
    pub account: AccountId,
    /// `remove` (the default) undoes a wrong binding; `keep` is for a bank account whose id the
    /// bank replaced, and leaves every posted transaction and balance in the account.
    #[serde(default)]
    pub history: UnbindHistory,
}

/// Which unbind to preview.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct UnbindPreviewQuery {
    /// What becomes of the history, as `unbindProviderAccount` takes it (default `remove`).
    pub history: Option<UnbindHistory>,
}

/// What unbinding a provider account would do now.
#[derive(Debug, Serialize, ToSchema)]
pub struct UnbindPreview {
    #[serde(flatten)]
    pub counts: UnbindView,
    /// What leaves the account, what stays and how it comes back, in fixed words to show the
    /// member before unbinding.
    pub text: &'static str,
}

const UNBIND_TEXT: &str = "Transactions only this bank account reported and nobody worked on \
    leave the account, and so do the balances it reported. Transactions a person worked on stay, \
    flagged source_removed, and so do those merged or told apart by hand and those another \
    provider reports too. What leaves is held, and comes back when this bank \
    account is bound again, to this account or to the right one, unless its connection is \
    removed before that. A category only a rule filled comes back only if a rule that is still \
    enabled fills it. A balance this bank account's sync wrote over one from another provider \
    or a person, for the same day, isn't restored: that day stays empty until a balance is \
    reported or recorded for it again. If the bank only gave the \
    account a new id, keep the history instead: otherwise older history leaves too, the new id \
    brings back only the days its provider still reports, and the rest comes back only when this \
    one is bound again. If two \
    bank accounts are bound the wrong way round, unbind both before binding either: otherwise a \
    purchase alike in both can take the other one's note. If this bank account is now under a \
    new connection, remove the old connection, or bind the new one before unbinding this one: \
    otherwise each purchase a person worked on comes twice, flagged.";
const HISTORY_STAYS_TEXT: &str = "The connection is removed, so nothing could bring this \
    history back: every transaction and balance stays in the account. Only the link ends, and \
    this bank account can't be bound again.";
const HISTORY_KEPT_TEXT: &str = "Every posted transaction and balance stays in the account: only \
    the link ends. Its pending transactions end with it, since nothing would say that they posted: \
    those nobody worked on are deleted, and the others stay, flagged source_removed. This is for a \
    bank account the bank gave a new id: bind the new one to the same account next. A purchase both \
    report counts once where that is certain. Otherwise it is flagged as a possible duplicate, and \
    counts twice until someone says whether the two are one. If this bank account was bound to the \
    wrong account, remove the history instead: kept, it can't be bound to another account.";

impl UnbindPreview {
    fn new(counts: UnbindView, history: UnbindHistory) -> Self {
        let text = match (history, counts.history_stays) {
            (UnbindHistory::Keep, _) => HISTORY_KEPT_TEXT,
            (UnbindHistory::Remove, true) => HISTORY_STAYS_TEXT,
            (UnbindHistory::Remove, false) => UNBIND_TEXT,
        };
        Self { counts, text }
    }
}

/// An account to create for a provider account.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewLinkedAccountRequest {
    /// 1 to 100 characters, without control characters; by default the
    /// provider account's name.
    pub name: Option<String>,
    /// By default `kind_hint`, the kind the provider reports; required when it reports none.
    /// `suggested_kind` is never the default: to use it, ask a member first, then send it here.
    pub kind: Option<AccountKind>,
    /// A chosen liquidity class; by default the kind's.
    pub liquidity: Option<LiquidityClass>,
    /// Count the account in net worth (default true, and always false for an account that isn't the household's)
    pub include_in_net_worth: Option<bool>,
    /// Count the account in the forecast (default true, and always false for an account that isn't the household's)
    pub include_in_forecast: Option<bool>,
    /// Whose money it is; by default the kind's (`someone_else` for `education` and `custodial`,
    /// `given_away` for `charitable`, otherwise `household`). A value given here stays over a
    /// later change of kind.
    pub belongs_to: Option<BelongsTo>,
    /// Who or what an account that isn't the household's is held for: 1 to 64 characters with
    /// something visible and no control, format or separator characters. `""` (or only plain spaces) is
    /// the same as absent.
    pub beneficiary: Option<String>,
}

assert_no_debug!(NewLinkedAccountRequest);

/// The provider accounts the token may see.
#[utoipa::path(
    get,
    path = "/api/v1/provider-accounts",
    operation_id = "listProviderAccounts",
    tag = tags::CONNECTIONS,
    description = "The accounts every connection reports, oldest first; only those not yet \
                   bound to an account with `unbound=true` (dismissed ones included, with \
                   `dismissed_at` set). Needs `read`. A token with account \
                   grants sees the bound ones whose account it sees, and the unbound ones only \
                   with `all` at `transactions`.",
    security(("bearer" = [])),
    params(ProviderAccountListQuery),
    responses(
        (status = 200, description = "The provider accounts.", body = ProviderAccountList),
        CommonProblems,
    ),
)]
pub(super) async fn list(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<ProviderAccountListQuery>,
) -> Result<Json<ProviderAccountList>, Problem> {
    let items = state
        .sync
        .list_provider_accounts(&actor, query.unbound.unwrap_or(false))
        .await?;
    Ok(Json(ProviderAccountList { items }))
}

/// Binds a provider account to an account.
#[utoipa::path(
    post,
    path = "/api/v1/provider-accounts/{provider_account_id}/bind",
    operation_id = "bindProviderAccount",
    tag = tags::CONNECTIONS,
    description = "Binds an unbound provider account to an open account in the same currency. \
                   The records synced while it was unbound become the account's transactions \
                   and the balances reported meanwhile its history, without replacing a balance \
                   it has for that day, and later syncs bring the rest. After \
                   `unbindProviderAccount`, each record goes back to the transaction it left \
                   (`rejoined`), and one kept in the account it was bound to before moves here \
                   with everything entered on it (`moved`). `left_behind` counts those that got \
                   no record back and stay where they are: tell the member, since a purchase \
                   may show twice. `possible_duplicates` counts those flagged, such as a \
                   purchase a member entered by hand that the bank reports too: both count until \
                   the member says whether they are one, so list them with \
                   `flag=possible_duplicate` and ask, then `mergeTransactions` or \
                   `dismissDuplicate`. A moved transaction brings its notes and splits, so whoever \
                   reads this account can then read them, a token granted only this account \
                   included. Needs `write` on the account; a token with \
                   account grants also needs `all` at `write`.",
    security(("bearer" = [])),
    params(ProviderAccountPath),
    request_body = BindRequest,
    responses(
        (status = 200, description = "The provider account, now bound, and what its held \
                                      records found.",
         body = BoundView),
        (status = 409, description = "`currency_mismatch` when the currencies differ; \
                                      `conflict` when the provider account is already bound, \
                                      its connection is removed, the account is closed, another \
                                      provider account of the connection feeds it, or a \
                                      transaction would move to the account its transfer's \
                                      other leg is in.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn bind(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<ProviderAccountPath>,
    TypedJson(body): TypedJson<BindRequest>,
) -> Result<Json<BoundView>, Problem> {
    let bound = state
        .sync
        .bind(&actor, path.provider_account_id, body.account)
        .await?;
    Ok(Json(bound))
}

/// Says what unbinding a provider account would do.
#[utoipa::path(
    get,
    path = "/api/v1/provider-accounts/{provider_account_id}/unbind-preview",
    operation_id = "previewUnbindProviderAccount",
    tag = tags::CONNECTIONS,
    description = "What `unbindProviderAccount` would do now, changing nothing: how much leaves \
                   the account and from which day on, how much stays because a person worked on \
                   it, and `text`, which says it in words. Show both to the member, and unbind \
                   only once they agree. The counts are of now, and a sync before the unbind can \
                   change them: what an unbind deletes untouched returns with the next bind. \
                   Needs what unbinding needs: `write` and every area; a \
                   token with account grants also needs `all` at `write`.",
    security(("bearer" = [])),
    params(ProviderAccountPath, UnbindPreviewQuery),
    responses(
        (status = 200, description = "What unbinding would do.", body = UnbindPreview),
        (status = 409, description = "`conflict` when the provider account is not bound.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn unbind_preview(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<ProviderAccountPath>,
    TypedQuery(query): TypedQuery<UnbindPreviewQuery>,
) -> Result<Json<UnbindPreview>, Problem> {
    let history = query.history.unwrap_or_default();
    let counts = state
        .sync
        .unbind_preview_with(&actor, path.provider_account_id, history)
        .await?;
    Ok(Json(UnbindPreview::new(counts, history)))
}

/// Unbinds a provider account from its account.
#[utoipa::path(
    post,
    path = "/api/v1/provider-accounts/{provider_account_id}/unbind",
    operation_id = "unbindProviderAccount",
    tag = tags::CONNECTIONS,
    description = "Undoes a binding to the wrong account; `bindProviderAccount` then binds the \
                   right one. Transactions only this provider account reported and nobody \
                   touched leave the account, and so do the balances it reported. Those a \
                   person worked on stay, flagged `source_removed`, until a bind moves them. One \
                   entered by hand goes back to what was entered, unflagged, until then. \
                   Its records are held, syncs go on holding what they bring, and binding it \
                   again brings them back, unless its connection is removed first. An account the bank gave a new \
                   id is not a wrong binding: unbind the old id with `history` `keep`, which ends \
                   the binding and leaves the history, then bind the new one to the same \
                   account. With two provider accounts bound the \
                   wrong way round, unbind both before binding either, on one connection or \
                   two: otherwise a purchase alike in both can take the other's note. With the \
                   same bank account under a new connection, remove the old connection, or bind \
                   the new one before unbinding the old: otherwise each purchase a person \
                   worked on comes twice, flagged. When the connection is removed only \
                   the binding ends, and the history stays (`history_stays`). Ask \
                   `previewUnbindProviderAccount` first. Audited. Needs `write` and every area; \
                   a token with account grants also needs `all` at `write`.",
    security(("bearer" = [])),
    params(ProviderAccountPath),
    request_body = UnbindRequest,
    responses(
        (status = 200, description = "What unbinding did.", body = UnbindView),
        (status = 409, description = "`conflict` when the provider account is not bound, or \
                                      bound to another account than `account`. Or \
                                      `answered_by_member`: an agent's change would leave a bill \
                                      unpaid that a member said was paid in full. Tell the \
                                      member.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn unbind(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<ProviderAccountPath>,
    TypedJson(body): TypedJson<UnbindRequest>,
) -> Result<Json<UnbindView>, Problem> {
    let done = state
        .sync
        .unbind_with(&actor, path.provider_account_id, body.account, body.history)
        .await?;
    Ok(Json(done))
}

/// Creates an account for a provider account and binds it.
#[utoipa::path(
    post,
    path = "/api/v1/provider-accounts/{provider_account_id}/create-account",
    operation_id = "createAccountForProviderAccount",
    tag = tags::CONNECTIONS,
    description = "Creates an account in the provider account's currency, exactly as \
                   `createAccount` does, and binds the provider account to it, in one step. \
                   The records synced while it was unbound become the account's transactions \
                   and the balances reported meanwhile its history. With no `kind` it takes the \
                   provider's `kind_hint`, and without one is refused with a 422: \
                   `suggested_kind` is a guess from the name and is never applied. \
                   Needs `write`; a token with account grants also needs `all` at `write`.",
    security(("bearer" = [])),
    params(ProviderAccountPath),
    request_body = NewLinkedAccountRequest,
    responses(
        (status = 201, description = "The account and the provider account bound to it.",
         body = LinkedAccountView),
        (status = 409, description = "`currency_mismatch` when the provider's currency is not \
                                      a supported ISO 4217 code; `conflict` when the provider \
                                      account is already bound or its connection is removed.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn create_account(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<ProviderAccountPath>,
    TypedJson(body): TypedJson<NewLinkedAccountRequest>,
) -> Result<(StatusCode, Json<LinkedAccountView>), Problem> {
    let input = NewLinkedAccountInput {
        name: body.name,
        kind: body.kind,
        liquidity: body.liquidity,
        include_in_net_worth: body.include_in_net_worth,
        include_in_forecast: body.include_in_forecast,
        belongs_to: body.belongs_to,
        beneficiary: body.beneficiary,
    };
    let linked = state
        .sync
        .create_account_and_bind(&actor, path.provider_account_id, input)
        .await?;
    Ok((StatusCode::CREATED, Json(linked)))
}

/// Dismisses an unbound provider account.
#[utoipa::path(
    post,
    path = "/api/v1/provider-accounts/{provider_account_id}/dismiss",
    operation_id = "dismissProviderAccount",
    tag = tags::CONNECTIONS,
    description = "Says an unbound provider account is meant to stay unbound, such as a custodial \
                   or charity account: it then raises no forecast caution and is not counted as \
                   waiting to be set up. It stays listed, with `dismissed_at` set, and syncs and \
                   holds its records as any unbound account does; the open holds it has now end, \
                   so a transaction that waited for one can be deleted. It can still be bound, which \
                   clears the dismissal, and `restoreProviderAccount` takes it back. Audited. \
                   Needs `write`; a token with account grants also needs `all` at `write`.",
    security(("bearer" = [])),
    params(ProviderAccountPath),
    responses(
        (status = 200, description = "The provider account, now dismissed.",
         body = ProviderAccountView),
        (status = 409, description = "`conflict` when the provider account is bound, already \
                                      dismissed or its connection is removed.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn dismiss(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<ProviderAccountPath>,
) -> Result<Json<ProviderAccountView>, Problem> {
    Ok(Json(
        state
            .sync
            .dismiss_provider_account(&actor, path.provider_account_id)
            .await?,
    ))
}

/// Takes back the dismissal of a provider account.
#[utoipa::path(
    post,
    path = "/api/v1/provider-accounts/{provider_account_id}/restore",
    operation_id = "restoreProviderAccount",
    tag = tags::CONNECTIONS,
    description = "Takes back `dismissProviderAccount`: an unbound provider account raises its \
                   forecast caution again and counts as waiting to be set up. Audited. \
                   Needs `write`; a token with account grants also needs `all` at `write`.",
    security(("bearer" = [])),
    params(ProviderAccountPath),
    responses(
        (status = 200, description = "The provider account, no longer dismissed.",
         body = ProviderAccountView),
        (status = 409, description = "`conflict` when the provider account is not dismissed or \
                                      its connection is removed.",
         body = ProblemBody, content_type = "application/problem+json"),
        CommonProblems,
    ),
)]
pub(super) async fn restore(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedPath(path): TypedPath<ProviderAccountPath>,
) -> Result<Json<ProviderAccountView>, Problem> {
    Ok(Json(
        state
            .sync
            .restore_provider_account(&actor, path.provider_account_id)
            .await?,
    ))
}
