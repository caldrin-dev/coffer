//! `GET /api/v1/changes`: whether anything changed, in one small read.

use axum::extract::State;
use axum::{Extension, Json};
use coffer_domain::policy::{AccountLevel, Action, authorize, authorize_every_account};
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
    /// Opaque: compare it, never order it or read it. An answer the phone app kept from
    /// before is current while the `ETag` it came with is `W/"<state>"`.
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
                   restarts, and is another one for each app session and each token. The \
                   phone app's answer kept from before is current while its own `ETag` holds \
                   this value. An agent's answers have no `ETag`: ask this first, read, and \
                   read again once the value differs. It may move when no answer changed. It \
                   says nothing of `listConnections`, whose `next_sync_at` follows the clock. A \
                   token needs every account at `transactions`: for any other it would tell of \
                   changes in accounts the token can't see.",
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
    authorize(&actor, Action::ReadHousehold)?;
    let household = &state.household_state;
    // The state of the answer's own tag, for the app.
    let mut moment = match slot.tag() {
        Some(tag) => tag.moment.clone(),
        None => household.moment().await.map_err(AuthError::from)?,
    };
    loop {
        if actor.app().is_none() {
            // After the state is read, so a token whose grants are cut meanwhile learns of
            // nothing later. One revoked or narrowed since it was looked up gets this last
            // answer, as from any operation.
            let access = state.access.resolve(&actor).await?;
            authorize_every_account(&actor, &access, AccountLevel::Transactions)?;
        }
        if household.is_still_day_of(&moment) {
            return Ok(Json(ChangesView {
                state: household.state(&moment, &actor),
                today: moment.today(),
            }));
        }
        // Midnight passed: yesterday's state would have yesterday's answers taken for current.
        moment = household.moment().await.map_err(AuthError::from)?;
    }
}
