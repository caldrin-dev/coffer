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
use super::super::schema::Operation;
use crate::http::api::extract::TypedJsonBytes;
use crate::http::idempotency::IdempotencyKey;
use crate::http::problem::Problem;

/// What a create handler is called with, beside the state and the actor.
pub(super) struct Creation<T> {
    pub uri: Uri,
    pub key: Option<IdempotencyKey>,
    pub body: TypedJsonBytes<T>,
}

/// The `POST` of `operation` that `arguments` stand for. Keys are shared with the API, but a
/// key replays between the two only when the API's body is byte for byte what the tool
/// sends (compact JSON, members in the order of their names); any other body is refused
/// as another request, and nothing is created.
///
/// The path, which keeps the keys of operations apart, is the document's. One with
/// parameters is refused: unfilled, it would let one resource's key answer for another.
pub(super) fn creation<T>(
    arguments: Arguments,
    operation: &'static str,
) -> Result<Creation<T>, Problem>
where
    T: DeserializeOwned + ToSchema,
{
    let path = path_of(operation)?;
    creation_at(arguments, path.to_owned())
}

/// As [`creation`], for an operation on one resource: `parameter` is the name of its path
/// parameter and the resource's id, as the API's own path writes it.
pub(super) fn creation_on<T>(
    arguments: Arguments,
    operation: &'static str,
    (name, id): (&str, &str),
) -> Result<Creation<T>, Problem>
where
    T: DeserializeOwned + ToSchema,
{
    let path = path_of(operation)?.replace(&format!("{{{name}}}"), id);
    creation_at(arguments, path)
}

fn path_of(operation: &'static str) -> Result<&'static str, Problem> {
    let found = Operation::find(operation).map_err(|_| internal_problem())?;
    Ok(found.path())
}

fn creation_at<T>(mut arguments: Arguments, path: String) -> Result<Creation<T>, Problem>
where
    T: DeserializeOwned + ToSchema,
{
    if path.contains('{') {
        return Err(internal_problem());
    }
    let uri = Uri::try_from(path).map_err(|_| internal_problem())?;
    let key = arguments.take_key()?;
    Ok(Creation {
        uri,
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
