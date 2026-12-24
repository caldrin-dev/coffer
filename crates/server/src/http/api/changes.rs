//! `GET /api/v1/changes`: whether anything changed, in one small read.

use axum::http::StatusCode;
use axum::{Extension, Json};
use coffer_domain::policy::{Action, authorize};
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use super::openapi::tags;
use super::state_tags::TagSlot;
use crate::auth::AuthError;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem, ProblemCode};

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
                   restarts, and is another one for each app session. An answer kept from \
                   before is current while its own `ETag` holds this value; it may move when \
                   that answer didn't change. Only for the phone app: an agent token gets a \
                   403, since it would tell of changes in accounts the token can't see.",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The state now.", body = ChangesView),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    ApiActor(actor): ApiActor,
    Extension(slot): Extension<TagSlot>,
) -> Result<Json<ChangesView>, Problem> {
    authorize(&actor, Action::ReadHousehold)?;
    if actor.app().is_none() {
        return Err(
            Problem::new(StatusCode::FORBIDDEN, ProblemCode::Forbidden, "Forbidden").with_detail(
                "only the phone app may ask whether anything changed: no agent token may"
                    .to_owned(),
            ),
        );
    }
    let Some(tag) = slot.tag() else {
        return Err(AuthError::Internal("the household's state could not be read").into());
    };
    Ok(Json(ChangesView {
        state: tag.state.clone(),
        today: tag.moment.today(),
    }))
}
