//! `GET /api/v1/changes`: whether anything changed, in one small read, and with `wait` held
//! until something does (`held_questions.rs`).

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::{Extension, Json};
use coffer_domain::identity::Actor;
use coffer_domain::policy::{AccountLevel, Action, authorize, authorize_every_account};
use coffer_store::{Bell, Going};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use utoipa::{IntoParams, ToSchema};

use super::extract::TypedQuery;
use super::openapi::tags;
use super::state_tags::TagSlot;
use crate::auth::AuthError;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};
use crate::http::routes::Class;
use crate::http::{AppState, busy, places};
use crate::places::{Held, credential_of};

/// The longest `wait`, in seconds. A client's own limit and a proxy's are 60 as a rule.
const LONGEST_WAIT: u8 = 25;

/// What the asker holds already, and how long it would wait for something newer.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ChangesQuery {
    /// The `state` of an earlier answer to the same app session or token. Without it, or with
    /// anything else, even another's state, there is nothing to wait for and the answer comes
    /// at once.
    #[param(example = "k3J9xQ2mT0aVb7LrYc5NwA")]
    pub since: Option<String>,
    /// How many seconds to wait, from when the request arrived, while the state is still
    /// `since`. By default 0: the answer comes at once.
    #[param(minimum = 0, maximum = 25, default = 0)]
    #[serde(default)]
    pub wait: u8,
}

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

/// When a request arrived, and the bell that rings for each change since. It is the first the
/// handler extracts: the state is read as early as when the credential is looked up, and a
/// change after that reading has to ring.
#[derive(Debug)]
pub(super) struct Arrival {
    at: Instant,
    bell: Bell,
}

impl FromRequestParts<AppState> for Arrival {
    type Rejection = Infallible;

    fn from_request_parts(
        _: &mut Parts,
        state: &AppState,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        std::future::ready(Ok(Self {
            at: Instant::now(),
            bell: state.store.bell(),
        }))
    }
}

/// What a question has while it reads, as any read does. Dropped before each wait, whole: a
/// question that waits must not take a place from its credential's other requests, nor count
/// among those that run.
struct Reading {
    _held: Held,
    _counted: Option<Going>,
}

impl Reading {
    /// Lets `actor`'s question read, once its credential has a place for it, and says who they
    /// are by then. It may be refused each time, as any read is.
    async fn begin(state: &AppState, actor: Actor) -> Result<(Actor, Self), Problem> {
        let counted = busy::begun(state, &actor, Class::HeldRead);
        let entry = places::enter(&state.places, &actor)?;
        let (actor, held) = places::hold(state, entry, actor, Class::HeldRead).await?;
        let reading = Self {
            _held: held,
            _counted: counted,
        };
        Ok((actor, reading))
    }
}

/// Whether anything changed.
#[utoipa::path(
    get,
    path = "/api/v1/changes",
    operation_id = "getChanges",
    tag = tags::META,
    params(ChangesQuery),
    description = "One value for everything the household's answers depend on. It moves with \
                   every write, at midnight in the household's time zone and when the server \
                   restarts, and is another one for each app session and each token. The \
                   phone app's answer kept from before is current while its own `ETag` holds \
                   this value. An agent's answers have no `ETag`: ask this first, read, and \
                   read again once the value differs. It may move when no answer changed. It \
                   says nothing of `listConnections`, whose `next_sync_at` follows the clock. A \
                   token needs every account at `transactions`: for any other it would tell of \
                   changes in accounts the token can't see.\n\n\
                   With `since` and `wait` the question is held: while the state is still \
                   `since`, the answer waits until it moves, and one second more for the changes \
                   that come together, but never longer than `wait` seconds in all, beside the \
                   time any read takes. Then it gives the state as it is, changed or not. \
                   Midnight, and a command run beside \
                   the server, show only when the wait ends. It may also come early with nothing \
                   changed: at most 4 questions of an app session or token wait at once and 32 \
                   in all, one more is answered at once, and so is each when the server stops. \
                   So leave some seconds between two questions when nothing changed. A question \
                   that waits isn't among the requests its app session or token has in progress. \
                   It is whenever it reads, so it can be refused as they are, with a 429 or a \
                   503, when it is asked and when its wait ends. A \
                   credential that ends while its question waits gets a 401.",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The state now.", body = ChangesView),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    Arrival { at, mut bell }: Arrival,
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<ChangesQuery>,
    Extension(slot): Extension<TagSlot>,
) -> Result<Json<ChangesView>, Problem> {
    if query.wait > LONGEST_WAIT {
        return Err(Problem::invalid_request(&format!(
            "the `wait` parameter must be a whole number from 0 to {LONGEST_WAIT}"
        )));
    }
    let deadline = at + Duration::from_secs(query.wait.into());
    let (mut actor, mut reading) = Reading::begin(&state, actor).await?;
    let household = &state.household_state;
    // The state of the answer's own tag, for the app.
    let mut moment = match slot.tag() {
        Some(tag) => tag.moment,
        None => household.moment().await.map_err(AuthError::from)?,
    };
    let mut over = query.wait == 0;
    let mut place = None;
    loop {
        // After the state is read, so a token whose grants are cut meanwhile learns of nothing
        // later. One revoked or narrowed since it was looked up gets this last answer, as from
        // any operation.
        may_ask(&state, &actor).await?;
        if household.is_still_day_of(&moment) {
            let now = household.state(&moment, &actor);
            let waits = !over && query.since.as_ref() == Some(&now);
            if waits && place.is_none() {
                place = household.questions().place(credential_of(&actor));
            }
            let Some(held) = place.as_mut().filter(|_| waits) else {
                // The answer's tag is the state it tells.
                slot.refill(household, &actor, moment.clone());
                return Ok(Json(ChangesView {
                    state: now,
                    today: moment.today(),
                }));
            };
            // No connection, turn or other place is held while it waits.
            drop(reading);
            let rung = held.rung(&mut bell, deadline).await;
            if let Some(settled) = rung {
                // What ends a credential rings too, and is answered now.
                let (woken, checking) = Reading::begin(&state, actor).await?;
                may_ask(&state, &as_it_is_now(&state, &woken).await?).await?;
                drop(checking);
                held.settled(settled).await;
            }
            over = rung.is_none();
            (actor, reading) = Reading::begin(&state, actor).await?;
        }
        // Midnight passed, and yesterday's state would have yesterday's answers taken for
        // current; or the question waited. The bell before the state, as when it arrived.
        bell.heard();
        moment = household.moment().await.map_err(AuthError::from)?;
        actor = as_it_is_now(&state, &actor).await?;
    }
}

/// `actor` read again: a token ended, a session ended or expired, or a member disabled while
/// the question waited gets nothing.
async fn as_it_is_now(state: &AppState, actor: &Actor) -> Result<Actor, Problem> {
    Ok(state.access.current(actor, state.clock.now()).await?)
}

/// Refuses who may not ask: a token that doesn't see every account.
async fn may_ask(state: &AppState, actor: &Actor) -> Result<(), Problem> {
    authorize(actor, Action::ReadHousehold)?;
    if actor.app().is_none() {
        let access = state.access.resolve(actor).await?;
        authorize_every_account(actor, &access, AccountLevel::Transactions)?;
    }
    Ok(())
}
