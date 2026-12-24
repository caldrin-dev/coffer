//! [`ApiRouter`]: the only way to add an API route, so every route is in
//! the OpenAPI document.

use axum::Router;
use axum::extract::DefaultBodyLimit;
use utoipa::IntoResponses as _;
use utoipa::openapi::OpenApi;
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouter};

use super::openapi;
use crate::http::AppState;
use crate::http::problem::LateBodyProblem;

/// The largest request body any `/api/v1` operation accepts.
pub(super) const BODY_LIMIT: usize = 256 * 1024;

/// API routes and their OpenAPI operations, built together.
pub struct ApiRouter(OpenApiRouter<AppState>);

impl ApiRouter {
    /// No routes yet; the document's info, servers, tags and security
    /// scheme are set.
    #[must_use]
    pub fn new() -> Self {
        Self(OpenApiRouter::with_openapi(openapi::base()))
    }

    /// Adds the routes of one `utoipa_axum::routes!` invocation, documented
    /// by their `#[utoipa::path]`.
    #[must_use]
    pub fn op(self, routes: UtoipaMethodRouter<AppState>) -> Self {
        Self(self.0.routes(routes))
    }

    /// The router, limited to [`BODY_LIMIT`] bytes of body, and the
    /// document describing it.
    pub fn split(self) -> (Router<AppState>, OpenApi) {
        let (router, mut document) = self.0.split_for_parts();
        document_late_bodies(&mut document);
        (router.layer(DefaultBodyLimit::max(BODY_LIMIT)), document)
    }
}

/// Documents the answer to a late body on every operation that takes one, since one layer
/// gives it for them all.
fn document_late_bodies(document: &mut OpenApi) {
    for path in document.paths.paths.values_mut() {
        let operations = [
            &mut path.put,
            &mut path.post,
            &mut path.patch,
            &mut path.delete,
        ];
        for operation in operations.into_iter().flatten() {
            if operation.request_body.is_some() {
                operation
                    .responses
                    .responses
                    .extend(LateBodyProblem::responses());
            }
        }
    }
}

impl Default for ApiRouter {
    fn default() -> Self {
        Self::new()
    }
}
