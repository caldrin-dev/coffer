//! `GET /api/v1/changes`: whether anything changed, in one small read.

use axum::extract::State;
use axum::{Extension, Json};
use coffer_domain::policy::{AccountLevel, authorize_every_account};
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use super::openapi::tags;
use super::state_tags::TagSlot;
use crate::auth::AuthError;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};

/// What the household's answers stand at.
#[derive(Debug, Serialize, ToSchema)]
pub struct ChangesView {
    /// Opaque: compare it, never order it or read it. An answer kept from before is current
    /// while the `ETag` it came with is `W/"<state>"`.
    #[schema(example = "k3J9xQ2mT0aVb7LrYc5NwA")]
    pub state: String,
    /// The household's day, in its own time zone.
    #[schema(value_type = String, format = Date)]
    pub today: Date,
}

/// Whether anything changed.
#[utoipa::path(
    get,
    path = "/api/v1/changes",
    operation_id = "getChanges",
    tag = tags::META,
    description = "One value for everything the household's answers depend on. It moves with \
                   every write, at midnight in the household's time zone and when the server \
                   restarts, and is another one for each token. An answer kept from before is \
                   current while its own `ETag` holds this value; it may move when that answer \
                   didn't change. For the phone app and for tokens that see every account at \
                   `transactions`: for any other it would tell of changes in accounts they \
                   can't see.",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The state now.", body = ChangesView),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    Extension(slot): Extension<TagSlot>,
) -> Result<Json<ChangesView>, Problem> {
    let Some(tag) = slot.tag() else {
        let access = state.access.resolve(&actor).await?;
        authorize_every_account(&actor, &access, AccountLevel::Transactions)?;
        return Err(AuthError::Internal("the household's state could not be read").into());
    };
    Ok(Json(ChangesView {
        state: tag.state.clone(),
        today: tag.moment.today(),
    }))
}
