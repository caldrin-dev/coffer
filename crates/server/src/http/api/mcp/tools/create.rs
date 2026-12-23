//! What every create tool shares: the arguments read as the API reads a `POST` with its
//! `Idempotency-Key`, and the handler's response read back. The handler keeps the key.

use axum::body::to_bytes;
use axum::http::Uri;
use axum::response::Response;
use serde::de::DeserializeOwned;
use serde_json::Value;
use utoipa::ToSchema;

use super::super::arguments::Arguments;
use super::super::internal_problem;
use crate::http::api::extract::TypedJsonBytes;
use crate::http::idempotency::IdempotencyKey;
use crate::http::problem::Problem;

/// What a create handler is called with, beside the state and the actor.
pub(super) struct Creation<T> {
    pub uri: Uri,
    pub key: Option<IdempotencyKey>,
    pub body: TypedJsonBytes<T>,
}

/// The `POST` to `path` that `arguments` stand for. A key and a body are the same request
/// here and over the API, so either replays the other.
pub(super) fn creation<T>(
    mut arguments: Arguments,
    path: &'static str,
) -> Result<Creation<T>, Problem>
where
    T: DeserializeOwned + ToSchema,
{
    let key = arguments.take_key()?;
    Ok(Creation {
        uri: Uri::from_static(path),
        key,
        body: arguments.body_bytes()?,
    })
}

/// What a create handler answered, made now or replayed.
pub(super) async fn created(answer: Result<Response, Problem>) -> Result<Value, Problem> {
    // The handler's own response, held in memory already: there is nothing to limit.
    let body = to_bytes(answer?.into_body(), usize::MAX)
        .await
        .map_err(|_| internal_problem())?;
    serde_json::from_slice(&body).map_err(|_| internal_problem())
}
