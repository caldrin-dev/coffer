//! The household's state as the `ETag` of the API's answers, and `304` for one the client
//! already holds.
//!
//! - **Taken before the answer is read.** [`ApiActor`](crate::http::extract::ApiActor) fills
//!   the request's [`TagSlot`] before the handler runs, from what was read before the
//!   credential was even looked up, and before the request waited for its places.
//! - **Only for the phone app.** The state moves with every write, so it would tell an agent
//!   whose token misses an account that something changed there. No token's answer is tagged,
//!   limited or not, so that they look alike whatever it may see: one that sees every account
//!   has `GET /api/v1/changes` to ask.
//! - **`304` replaces an answer that was given.** The handler always runs, so whatever it
//!   refuses stays refused, whichever tag came with the request. What a `304` spares is the
//!   sending; `GET /api/v1/changes` is the question that is cheap to answer.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use coffer_domain::identity::Actor;

use crate::household_state::{HouseholdState, Moment};
use crate::http::AppState;

/// Where the state of a request's answer waits while the answer is made. A request without one
/// gets no tag.
#[derive(Debug, Clone, Default)]
pub(in crate::http) struct TagSlot(Arc<Mutex<Option<Tag>>>);

/// The state an answer goes with.
#[derive(Debug, Clone)]
pub(super) struct Tag {
    pub(super) state: String,
    pub(super) moment: Moment,
}

impl TagSlot {
    /// Keeps the state at `moment` for `actor`, if they are the phone app.
    pub(in crate::http) fn fill(&self, household: &HouseholdState, actor: &Actor, moment: Moment) {
        // Filled already by the same request: the first is the older, and stands.
        if self.tag().is_none() {
            self.refill(household, actor, moment);
        }
    }

    /// Keeps the state at `moment` for `actor`, if they are the phone app, in place of an older
    /// one. Only for an answer that is that state: any other may have been read before it.
    pub(super) fn refill(&self, household: &HouseholdState, actor: &Actor, moment: Moment) {
        if actor.app().is_none() {
            return;
        }
        let state = household.state(&moment, actor);
        *self.kept() = Some(Tag { state, moment });
    }

    /// The state kept, if any.
    pub(super) fn tag(&self) -> Option<Tag> {
        self.kept().clone()
    }

    fn kept(&self) -> MutexGuard<'_, Option<Tag>> {
        // Set whole or not at all, whatever panicked.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Gives the answer to a `GET` or `HEAD` its tag, or `304` in its place when the request holds
/// that tag already.
pub(super) async fn tag(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return next.run(request).await;
    }
    let held: Vec<HeaderValue> = request
        .headers()
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .cloned()
        .collect();
    let slot = TagSlot::default();
    request.extensions_mut().insert(slot.clone());
    let response = next.run(request).await;
    let Some(tag) = slot.tag() else {
        return response;
    };
    let household = &state.household_state;
    if response.status() != StatusCode::OK || !household.is_still_day_of(&tag.moment) {
        return response;
    }
    let Ok(etag) = HeaderValue::from_str(&format!("W/\"{}\"", tag.state)) else {
        return response;
    };
    let mut answer = if held.iter().any(|list| names(list, &tag.state)) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        response
    };
    let headers = answer.headers_mut();
    headers.insert(header::ETAG, etag);
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    headers.insert(header::VARY, HeaderValue::from_static("authorization"));
    answer
}

/// Takes the slot away from a request whose answer follows the clock.
pub(super) async fn untagged(mut request: Request) -> Request {
    request.extensions_mut().remove::<TagSlot>();
    request
}

/// Whether `list`, the value of an `If-None-Match`, names `state`, by the weak comparison
/// (RFC 9110 §8.8.3.2). `*` names nothing here: it asks whether there is an answer at all, and
/// a whole one is never wrong.
fn names(list: &HeaderValue, state: &str) -> bool {
    let Ok(mut rest) = list.to_str() else {
        return false;
    };
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        let quoted = rest.strip_prefix("W/").unwrap_or(rest);
        let Some((tag, after)) = quoted
            .strip_prefix('"')
            .and_then(|opened| opened.split_once('"'))
        else {
            return false;
        };
        if tag == state {
            return true;
        }
        rest = after;
    }
}

#[cfg(test)]
mod tests;
