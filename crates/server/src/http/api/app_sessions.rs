//! `/api/v1/app-sessions`: the phone app exchanging its code, asking who is signed in and
//! signing out. A passkey approves the sign-in on coffer's own page (`pages/login/app.rs`).

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use coffer_domain::ids::AppSessionId;
use coffer_store::{AppSessionRecord, Member};
use jiff::Timestamp;
use secrecy::ExposeSecret as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::extract::TypedJson;
use super::members::MemberView;
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};

/// What the app sends to be signed in. It holds secrets, so it has no `Debug`.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAppSession {
    /// The `code` the sign-in page handed to the app. Any try spends it.
    code: String,
    /// The text whose SHA-256, in base64url, the app sent as `challenge` when it opened the
    /// sign-in page.
    verifier: String,
}

/// A phone app signed in as a member, without its token.
#[derive(Serialize, ToSchema)]
pub struct AppSessionView {
    pub id: AppSessionId,
    /// What the app calls the device it runs on.
    pub label: String,
    pub member: MemberView,
    pub started_at: Timestamp,
    /// When it ends if the app isn't used again. Each use moves it.
    pub expires_at: Timestamp,
    /// When it ends however much the app is used.
    pub latest_expires_at: Timestamp,
}

impl AppSessionView {
    fn new(member: &Member, session: &AppSessionRecord) -> Self {
        Self {
            id: session.id,
            label: session.label.as_str().to_owned(),
            member: MemberView::from(member),
            started_at: session.started_at,
            expires_at: session.idle_expires_at,
            latest_expires_at: session.absolute_expires_at,
        }
    }
}

/// An app that has just signed in. It holds a secret, so it has no `Debug`.
#[derive(Serialize, ToSchema)]
pub struct CreatedAppSession {
    /// The bearer token of every later request. It is shown only here.
    pub token: String,
    pub session: AppSessionView,
}

/// Exchange a sign-in code for a token.
#[utoipa::path(
    post,
    path = "/api/v1/app-sessions",
    operation_id = "createAppSession",
    tag = tags::IDENTITY,
    description = "Signs the phone app in: exchanges the one-use code of coffer's sign-in page, \
                   with the verifier only the app holds, for the token it uses from then on. \
                   Takes no credential. A wrong, used or expired code, a wrong verifier and an \
                   access ended meanwhile all get the same answer, and any try spends the code.",
    request_body = NewAppSession,
    responses(
        (status = 201, description = "The app is signed in; the token is shown only here.",
         body = CreatedAppSession),
        CommonProblems,
    ),
)]
pub(super) async fn create(
    State(state): State<AppState>,
    TypedJson(body): TypedJson<NewAppSession>,
) -> Result<impl IntoResponse, Problem> {
    let apps = state.identity.apps();
    let signed_in = apps.exchange(&body.code, &body.verifier).await?;
    let created = CreatedAppSession {
        token: signed_in.token.expose_secret().to_owned(),
        session: AppSessionView::new(&signed_in.member, &signed_in.session),
    };
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(created),
    ))
}

/// The app session the request came with.
#[utoipa::path(
    get,
    path = "/api/v1/app-sessions/current",
    operation_id = "getAppSession",
    tag = tags::IDENTITY,
    description = "Who the phone app is signed in as, and until when. Only for an app's own \
                   token: an agent token gets a 404, and asks `GET /api/v1/me` instead.",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The app's session and its member.", body = AppSessionView),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
) -> Result<Json<AppSessionView>, Problem> {
    let (member, session) = state.identity.apps().current(&actor).await?;
    Ok(Json(AppSessionView::new(&member, &session)))
}

/// Sign the app out.
#[utoipa::path(
    delete,
    path = "/api/v1/app-sessions/current",
    operation_id = "endAppSession",
    tag = tags::IDENTITY,
    description = "Signs the phone app out: its token stops working at once. Only for an app's \
                   own token.",
    security(("bearer" = [])),
    responses(
        (status = 204, description = "The app is signed out."),
        CommonProblems,
    ),
)]
pub(super) async fn end(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
) -> Result<StatusCode, Problem> {
    state.identity.apps().end_current(&actor).await?;
    Ok(StatusCode::NO_CONTENT)
}
