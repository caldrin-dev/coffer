//! Tells the store when a credential's request begins and ends, and logs how many it had at
//! once, at `debug` only. What is logged is a credential's id and numbers: never an address, a
//! path, a name or an amount.

use std::convert::Infallible;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{MatchedPath, Request, State};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use coffer_domain::identity::Actor;
use coffer_store::{Credential, Going, Store};

use super::AppState;
use super::routes::{Class, Classes};

/// How often the numbers are logged and start again. Stopping logs the last ones.
const EVERY: Duration = Duration::from_secs(300);

/// The request's class, and where its place among those going on is kept until it is
/// answered.
#[derive(Debug, Clone)]
struct Kept {
    class: Class,
    place: Arc<OnceLock<Going>>,
}

/// Ends what [`begun`] counted once the request is answered, or dropped.
pub(super) async fn count(
    State(classes): State<Arc<Classes>>,
    mut request: Request,
    next: Next,
) -> Response {
    // Nothing is counted that would never be logged.
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return next.run(request).await;
    }
    let path = request.extensions().get::<MatchedPath>();
    let kept = Kept {
        class: classes.of(request.method(), path.map(MatchedPath::as_str)),
        place: Arc::default(),
    };
    request.extensions_mut().insert(kept.clone());
    let response = next.run(request).await;
    drop(kept);
    response
}

/// Counts the request `parts` belong to as one of `actor`, once however often it is asked:
/// from when its credential was found good.
pub(super) fn begun(parts: &Parts, state: &AppState, actor: &Actor) {
    if let Some(Kept { class, place }) = parts.extensions.get::<Kept>() {
        place.get_or_init(|| {
            tracing::debug!(class = class.word(), "a request's class");
            state.store.request_of(actor)
        });
    }
}

/// Logs the numbers of `store` every few minutes, for as long as it is polled.
pub(crate) async fn log_now_and_then(store: &Store) -> Infallible {
    loop {
        tokio::time::sleep(EVERY).await;
        log(store);
    }
}

/// Logs the numbers of `store` since the last time.
pub(crate) fn log(store: &Store) {
    let busiest = store.take_busiest();
    for one in busiest.credentials {
        let (kind, credential) = match one.credential {
            Credential::Session(id) => ("session", id.to_string()),
            Credential::App(id) => ("app", id.to_string()),
            Credential::Agent(id) => ("token", id.to_string()),
        };
        tracing::debug!(
            kind,
            credential,
            requests = one.requests,
            running_peak = one.running.peak,
            running_usual = one.running.usual,
            waiting_peak = one.waiting.peak,
            waiting_usual = one.waiting.usual,
            "requests at once"
        );
    }
    tracing::debug!(
        connections = busiest.connections,
        writers_in_line = busiest.writers_in_line,
        longest_wait_ms = busiest.longest_wait.as_millis(),
        "the store at its busiest"
    );
}
