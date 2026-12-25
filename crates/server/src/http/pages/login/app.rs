//! The page the phone app opens in the system's browser sheet to be signed in, and the two
//! requests of its passkey ceremony. It starts no browser session and sets no cookie, and one
//! that is there changes nothing: it always asks for the passkey.

use std::str::FromStr as _;

use crate::http::routes::{Class, Routes, get, post};
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use coffer_domain::identity::Username;
use maud::html;
use serde::Deserialize;
use serde_json::{Value, json};

use super::FinishBody;
use crate::auth::{AppRequest, AuthError, CeremonyId};
use crate::http::AppState;
use crate::http::pages::layout::{Frame, auth_card, key_icon, page};
use crate::http::pages::{ApiJson, PageError};
use crate::http::problem::{Problem, ProblemCode};

/// The header whoever opens the page must add: a link sent to a member can't carry it. It says
/// nothing about which app opened it, since any app's sign-in sheet can add it.
const BEGIN_HEADER: &str = "X-Coffer-App";

pub(super) fn routes() -> Routes {
    Routes::new()
        .route("/app/sign-in", get(Class::Open, sign_in_page))
        .route("/auth/app/begin", post(Class::Open, begin))
        .route("/auth/app/finish", post(Class::Open, finish))
}

/// Unknown and repeated fields are refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    challenge: String,
    state: String,
    device: String,
}

/// The page, only for a request that carries [`BEGIN_HEADER`] and says everything as it must.
/// Neither refusal repeats what was sent.
async fn sign_in_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    asked: Result<Query<Asked>, QueryRejection>,
) -> Result<Response, PageError> {
    let mut begun = headers.get_all(BEGIN_HEADER).iter();
    let from_app = begun.next().is_some_and(|value| value == "1") && begun.next().is_none();
    if !from_app {
        return Err(PageError(
            Problem::new(
                StatusCode::FORBIDDEN,
                ProblemCode::Forbidden,
                "Start in the coffer app",
            )
            .with_detail(
                "This page signs the coffer app in, and it is meant to be opened by the app. If \
                 someone sent you this link, close it."
                    .to_owned(),
            ),
        ));
    }
    let request = asked
        .ok()
        .and_then(|Query(asked)| AppRequest::parse(&asked.challenge, &asked.state, &asked.device))
        .ok_or_else(PageError::not_found)?;
    let opened = state.identity.open_app_page(&request)?;
    let look = state.appearance.look(None).await;
    let form = html! {
        p {
            "An app asks to be signed in as you. It will see and change what you can in this \
             household until you sign it out."
        }
        // The app's words on a line of their own, so none can finish a sentence of coffer's,
        // and kept apart, so a name written right to left can't reorder the line.
        p { "Name it gives itself: " bdi { strong { (request.label().as_str()) } } }
        p { "Only continue if you just started this in the coffer app." }
        label.field {
            "Username"
            input #username .input type="text" autocomplete="username webauthn" maxlength="32"
                required;
        }
        button #login .btn .btn-primary .btn-block type="button" data-app-page=(opened) {
            (key_icon())
            "Sign the app in with a passkey"
        }
        p #result role="status" {}
        p.fine { "You can sign the app out on your Account page at any time." }
    };
    let frame = Frame {
        look,
        viewer: None,
        current: None,
        narrow: true,
    };
    let card = auth_card(look, "Sign in to the app", &form);
    Ok(page(&frame, "Sign in to the app", &card).into_response())
}

#[derive(Deserialize)]
struct BeginBody {
    /// What the page was served with.
    page: String,
    username: String,
}

async fn begin(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<BeginBody>,
) -> Result<Json<Value>, Problem> {
    let username = Username::parse(body.username.trim()).map_err(AuthError::Invalid)?;
    let (ceremony, options) = state
        .identity
        .begin_app_sign_in(&body.page, &username)
        .await?;
    Ok(Json(
        json!({ "ceremony": ceremony.as_str(), "options": options }),
    ))
}

/// Answers where the page goes: back to the app, with its code.
async fn finish(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<FinishBody>,
) -> Result<Response, Problem> {
    let ceremony = CeremonyId::from_str(&body.ceremony)?;
    let back = state
        .identity
        .finish_app_sign_in(ceremony, body.credential)
        .await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "redirect": back.as_str() })),
    )
        .into_response())
}
