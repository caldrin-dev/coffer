//! Liveness and readiness in one: the process is up and the database answers.

use crate::http::routes::{Class, Routes, get};
use axum::extract::State;
use axum::http::StatusCode;

use super::AppState;

pub(super) fn router() -> Routes {
    Routes::new().route("/healthz", get(Class::Open, healthz))
}

async fn healthz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    match state.store.ping().await {
        Ok(()) => (StatusCode::OK, "ok"),
        Err(err) => {
            tracing::error!(error = ?err, "health check failed");
            (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
        }
    }
}
