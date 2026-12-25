//! First-admin setup, new-member invite and re-enroll links: one page and one
//! ceremony for all three. The link's token is in the URL path.

use std::str::FromStr as _;

use crate::http::routes::{Class, Routes, get, post};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use coffer_domain::identity::{DisplayName, TokenName, Username};
use maud::html;
use serde::Deserialize;
use serde_json::{Value, json};
use webauthn_rs::prelude::RegisterPublicKeyCredential;

use super::layout::{Frame, auth_card, key_icon, page};
use super::{ApiJson, PageError, hand_over_session};
use crate::auth::{AuthError, CeremonyId, InvitePreview};
use crate::http::AppState;
use crate::http::problem::Problem;

pub fn routes() -> Routes {
    Routes::new()
        .route("/setup/{token}", get(Class::Open, link_page))
        .route("/invite/{token}", get(Class::Open, link_page))
        .route("/auth/enroll/begin", post(Class::Open, begin))
        .route("/auth/enroll/finish", post(Class::Open, finish))
}

async fn link_page(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Result<Response, PageError> {
    let preview = state.identity.describe_invite(&token).await?;
    let look = state.appearance.look(None).await;
    let form = html! {
        @match &preview {
            InvitePreview::NewMember { display_name } => {
                p { "Choose how you sign in to coffer." }
                label.field {
                    "Username"
                    input #username .input name="username" type="text" autocomplete="username"
                        maxlength="32" pattern="[a-z0-9_\\-]+" required;
                }
                label.field {
                    "Display name"
                    input #display-name .input name="display_name" type="text" maxlength="64"
                        value=(display_name.as_ref().map_or_default(DisplayName::as_str));
                }
            }
            InvitePreview::Reenroll => {
                p {
                    "Add a new passkey to your existing account. This signs you out everywhere else. "
                    "Your other passkeys and your agent tokens keep working: remove or revoke them on the Account page. "
                    "If you are an admin, so do the invites and re-enroll links you made: revoke them on the Invites page."
                }
            }
        }
        label.field {
            "Name for this passkey"
            input #label .input type="text" maxlength="64" value="passkey";
        }
        button #enroll .btn .btn-primary .btn-block type="button" {
            (key_icon())
            "Create passkey"
        }
        p #result role="status" {}
    };
    let frame = Frame {
        look,
        viewer: None,
        current: None,
        narrow: true,
    };
    let content = auth_card(look, "Create your passkey", &form);
    Ok(page(&frame, "Create your passkey", &content).into_response())
}

#[derive(Deserialize)]
struct BeginBody {
    token: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    display_name: String,
}

async fn begin(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<BeginBody>,
) -> Result<Json<Value>, Problem> {
    let username = non_empty(&body.username)
        .map(Username::parse)
        .transpose()
        .map_err(AuthError::Invalid)?;
    let display_name = non_empty(&body.display_name)
        .map(DisplayName::parse)
        .transpose()
        .map_err(AuthError::Invalid)?;
    let (ceremony, options) = state
        .identity
        .begin_enrollment(&body.token, username, display_name)
        .await?;
    Ok(Json(
        json!({ "ceremony": ceremony.as_str(), "options": options }),
    ))
}

#[derive(Deserialize)]
struct FinishBody {
    ceremony: String,
    label: String,
    credential: RegisterPublicKeyCredential,
}

async fn finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<FinishBody>,
) -> Result<Response, Problem> {
    let ceremony = CeremonyId::from_str(&body.ceremony)?;
    let label = TokenName::parse(&body.label).map_err(AuthError::Invalid)?;
    let signed_in = state
        .identity
        .finish_enrollment(ceremony, label, body.credential)
        .await?;
    Ok(hand_over_session(&state, &headers, &signed_in).await?)
}

fn non_empty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}
