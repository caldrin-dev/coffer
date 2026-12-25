//! [`ApiRouter`]: the only way to add an API route, so every route is in
//! the OpenAPI document.

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::Method;
use axum::middleware::map_request;
use utoipa::IntoResponses as _;
use utoipa::openapi::path::{ParameterBuilder, ParameterIn, Paths};
use utoipa::openapi::schema::Type;
use utoipa::openapi::{Header, ObjectBuilder, OpenApi, RefOr};
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouter, UtoipaMethodRouterExt as _};

use super::{openapi, state_tags};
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
    /// its `#[utoipa::path]`. The phone app gets a `GET`'s answer with the household's state
    /// (`state_tags.rs`), so it may depend on what is stored and on the household's day, never
    /// on the time of day.
    #[must_use]
    pub(super) fn op(self, class: Class, mut routes: UtoipaMethodRouter<AppState>) -> Self {
        document_tags(&mut routes.1);
        self.add(class, routes)
    }

    /// As [`Self::op`], for a `GET` whose answer follows the clock or shows when a credential
    /// was last used, or that refuses the phone app: it carries no state.
    #[must_use]
    pub(super) fn op_untagged(self, class: Class, routes: UtoipaMethodRouter<AppState>) -> Self {
        self.add(class, routes.layer(map_request(state_tags::untagged)))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the one place an API operation is routed, with its class"
    )]
    fn add(mut self, class: Class, routes: UtoipaMethodRouter<AppState>) -> Self {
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

/// Documents the tag that one layer gives every `GET` with a credential.
fn document_tags(paths: &mut Paths) {
    for operation in paths
        .paths
        .values_mut()
        .filter_map(|path| path.get.as_mut())
        .filter(|operation| operation.security.is_some())
    {
        let responses = &mut operation.responses.responses;
        let tag = || {
            let mut header = Header::new(ObjectBuilder::new().schema_type(Type::String));
            header.description = Some(
                "`W/\"<state>\"`, the `state` of `GET /api/v1/changes` from before this was \
                 read. Only for the phone app, never for an agent token. Sent back in \
                 `If-None-Match` while it still holds, it gets a `304` without a body."
                    .to_owned(),
            );
            header
        };
        if let Some(RefOr::T(answer)) = responses.get_mut("200") {
            answer.headers.insert("ETag".to_owned(), RefOr::T(tag()));
        }
        // The `304` is only in words: among the responses, a client of the last release would
        // meet a success it doesn't know, which `api_grows.py` refuses.
        let held = ParameterBuilder::new()
            .name("If-None-Match")
            .parameter_in(ParameterIn::Header)
            .description(Some(
                "Only for the phone app: the `ETag` of the answer it kept. While it holds, the \
                 answer is a `304` without a body. Ignored from an agent token.",
            ))
            .schema(Some(ObjectBuilder::new().schema_type(Type::String)));
        let parameters = operation.parameters.get_or_insert_default();
        parameters.push(RefOr::T(held.build()));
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
