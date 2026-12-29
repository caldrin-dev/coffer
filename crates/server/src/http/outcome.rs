//! What became of the change a failed request asked for (limits spec §5): whoever sent it must
//! know whether to send it again, since a purchase sent twice may be entered twice.
//!
//! [`Outcome::NotStarted`] is said by name, only by a refusal that comes before anything is
//! changed. [`Outcome::Unknown`] is said here of every other 5xx of a change, so that a new
//! handler can't forget it. Anything else says nothing.

use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};
use serde::Serialize;
use utoipa::ToSchema;

use super::pages::{ErrorPage, in_api};
use super::problem::{Problem, ProblemCode};

/// What became of the change a failed request asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Nothing was done: the same request can be sent again.
    NotStarted,
    /// The change may have been made, or part of it: send it again only with its
    /// `Idempotency-Key`, otherwise read first.
    Unknown,
}

/// How a person is told of [`Outcome::Unknown`].
pub(super) const LOOK_FIRST: &str = "Your change may have been made. Look before you try again.";

/// Operations of the API sent with `POST` that change nothing.
const ASKS_BY_POST: [&str; 2] = [
    "/api/v1/forecast/what-if",
    "/api/v1/statement-imports/preview",
];

/// Whether a request may change something. `/mcp` always may: which tool it calls isn't known
/// here, and a tool's own problem is inside a 200.
pub(super) fn may_change(method: &Method, path: &str) -> bool {
    let asks = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    !asks && !ASKS_BY_POST.contains(&path)
}

/// What was already said of a failure, if anything, then [`LOOK_FIRST`].
pub(super) fn look_first_after(said: Option<&str>) -> String {
    match said {
        Some(said) => format!("{}. {LOOK_FIRST}", said.trim_end_matches('.')),
        None => LOOK_FIRST.to_owned(),
    }
}

/// Says [`Outcome::Unknown`] on every 5xx of a change that doesn't say its outcome.
pub(super) async fn say_when_unknown(request: Request, next: Next) -> Response {
    let change = may_change(request.method(), request.uri().path());
    let in_api = in_api(request.uri());
    let mut response = next.run(request).await;
    if !change || !response.status().is_server_error() {
        return response;
    }
    if let Some(page) = response.extensions_mut().get_mut::<ErrorPage>() {
        page.say_when_unknown();
        return response;
    }
    let problem = match response.extensions().get::<Problem>() {
        Some(problem) => problem.clone(),
        // Such as an answer that couldn't be written.
        None if in_api => {
            let title = "Internal error";
            Problem::new(response.status(), ProblemCode::Internal, title)
        }
        None => return response,
    };
    let (mut parts, _) = response.into_parts();
    let (said, body) = problem.of_a_change().into_response().into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    if let Some(kind) = said.headers.get(header::CONTENT_TYPE) {
        parts.headers.insert(header::CONTENT_TYPE, kind.clone());
    }
    Response::from_parts(parts, body)
}

/// Whether a failure of a change leaves its outcome to be said.
pub(super) fn is_unsaid(status: StatusCode, outcome: Option<Outcome>) -> bool {
    status.is_server_error() && outcome.is_none()
}
