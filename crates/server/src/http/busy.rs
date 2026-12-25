//! Tells the store when a credential's request begins and ends, and logs how many it had at
//! once, at `debug` only. What is logged is a credential's id and numbers: never an address, a
//! path, a name or an amount.

use std::convert::Infallible;
use std::time::Duration;

use coffer_domain::identity::Actor;
use coffer_store::{Credential, Going, Store};

use super::AppState;
use super::places::log_refused;
use super::routes::Class;
use crate::places::Places;

/// How often the numbers are logged and start again. Stopping logs the last ones.
const EVERY: Duration = Duration::from_secs(300);

/// Counts a request of `class` as one of `actor`, whose credential was found good, until the
/// answer is dropped. Nothing is counted that would never be logged.
pub(super) fn begun(state: &AppState, actor: &Actor, class: Class) -> Option<Going> {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return None;
    }
    tracing::debug!(class = class.word(), "a request's class");
    Some(state.store.request_of(actor))
}

/// Logs the numbers of `store` every few minutes, and what was refused of `places`, for as long
/// as it is polled.
pub(crate) async fn log_now_and_then(store: &Store, places: &Places) -> Infallible {
    loop {
        tokio::time::sleep(EVERY).await;
        log(store, places);
    }
}

/// Logs the numbers of `store`, and what was refused of `places`, since the last time.
pub(crate) fn log(store: &Store, places: &Places) {
    log_refused(places);
    let busiest = store.take_busiest();
    for one in busiest.credentials {
        let (kind, credential) = kind_and_id(one.credential);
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

/// How a credential is named in the log.
pub(super) fn kind_and_id(credential: Credential) -> (&'static str, String) {
    match credential {
        Credential::Session(id) => ("session", id.to_string()),
        Credential::App(id) => ("app", id.to_string()),
        Credential::Agent(id) => ("token", id.to_string()),
    }
}
