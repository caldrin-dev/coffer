//! [`ApiRouter`]: the only way to add an API route, so every route is in
//! the OpenAPI document.

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::Method;
use utoipa::IntoResponses as _;
use utoipa::openapi::OpenApi;
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouter};

use super::openapi;
use crate::http::AppState;
use crate::http::problem::LateBodyProblem;
use crate::http::routes::{Class, Classes, Routes};

/// The largest request body any `/api/v1` operation accepts.
pub(super) const BODY_LIMIT: usize = 256 * 1024;

/// API routes, their classes and their OpenAPI operations, built together.
pub struct ApiRouter {
    router: OpenApiRouter<AppState>,
    classes: Classes,
}

impl ApiRouter {
    /// No routes yet; the document's info, servers, tags and security
    /// scheme are set.
    #[must_use]
    pub fn new() -> Self {
        Self {
            router: OpenApiRouter::with_openapi(openapi::base()),
            classes: Classes::default(),
        }
    }

    /// Adds one operation of `class`: `utoipa_axum::routes!` of one handler, documented by
    /// its `#[utoipa::path]`.
    #[must_use]
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place an API operation is routed, with its class"
    )]
    pub(super) fn op(mut self, class: Class, routes: UtoipaMethodRouter<AppState>) -> Self {
        let mut added = 0;
        for (path, item) in &routes.1.paths {
            let operations = [
                (Method::GET, &item.get),
                (Method::PUT, &item.put),
                (Method::POST, &item.post),
                (Method::PATCH, &item.patch),
                (Method::DELETE, &item.delete),
            ];
            for (method, operation) in operations {
                if let Some(id) = operation
                    .as_ref()
                    .and_then(|operation| operation.operation_id.as_deref())
                {
                    self.classes.add_operation(path, method, id, class);
                    added += 1;
                }
            }
        }
        debug_assert_eq!(added, 1, "one class is for one operation");
        self.router = self.router.routes(routes);
        self
    }

    /// The routes, limited to [`BODY_LIMIT`] bytes of body, and the document describing
    /// them.
    pub(super) fn split(self) -> (Routes, OpenApi) {
        let (router, mut document) = self.router.split_for_parts();
        document_late_bodies(&mut document);
        let router: Router<AppState> = router.layer(DefaultBodyLimit::max(BODY_LIMIT));
        (Routes::classed(router, self.classes), document)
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
