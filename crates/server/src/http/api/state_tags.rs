//! The household's state as the `ETag` of the API's answers, and `304` for one the client
//! already holds.
//!
//! - **Taken before the answer is read.** [`ApiActor`](crate::http::extract::ApiActor) fills
//!   the request's [`TagSlot`] before the handler runs, from what it read before it even
//!   looked the credential up.
//! - **Only for who sees every account.** The state moves with every write, so it would tell
//!   anyone else that something changed in what is hidden from them.
//! - **`304` replaces an answer that was given.** The handler always runs, so whatever it
//!   refuses stays refused, whichever tag came with the request. What a `304` spares is the
//!   sending; `GET /api/v1/changes` is the question that is cheap to answer.

use std::sync::{Arc, OnceLock};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use coffer_domain::identity::Actor;
use coffer_domain::policy::{AccountLevel, authorize_every_account};

use crate::household_state::Moment;
use crate::http::AppState;

/// Where the state of a request's answer waits while the answer is made. A request without one
/// gets no tag.
#[derive(Debug, Clone, Default)]
pub(in crate::http) struct TagSlot(Arc<OnceLock<Tag>>);

/// The state an answer goes with.
#[derive(Debug, Clone)]
pub(super) struct Tag {
    pub(super) state: String,
    pub(super) moment: Moment,
}

impl TagSlot {
    /// Keeps the state at `moment` for `actor`, if they see every account's transactions.
    pub(in crate::http) async fn fill(&self, state: &AppState, actor: &Actor, moment: Moment) {
        let access = match state.access.resolve(actor).await {
            Ok(access) => access,
            Err(error) => {
                tracing::warn!(error = ?error, "an answer goes without its state");
                return;
            }
        };
        if authorize_every_account(actor, &access, AccountLevel::Transactions).is_ok() {
            let tag = Tag {
                state: state.household_state.state(&moment, actor),
                moment,
            };
            // Filled already by the same request: the first is the older, and stands.
            let _ = self.0.set(tag);
        }
    }

    /// The state kept, if any.
    pub(super) fn tag(&self) -> Option<&Tag> {
        self.0.get()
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
    if response.status() != StatusCode::OK || !state.household_state.same_day(&tag.moment) {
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
