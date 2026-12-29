//! [`ApiRouter`]: the only way to add an API route, so every route is in
//! the OpenAPI document.

use axum::extract::DefaultBodyLimit;
use axum::http::Method;
use axum::middleware::map_request;
use utoipa::IntoResponses as _;
use utoipa::openapi::path::{Operation, ParameterBuilder, ParameterIn, Paths};
use utoipa::openapi::schema::Type;
use utoipa::openapi::{Header, ObjectBuilder, OpenApi, RefOr};
use utoipa_axum::router::{OpenApiRouter, UtoipaMethodRouter, UtoipaMethodRouterExt as _};

use super::{openapi, state_tags};
use crate::http::AppState;
use crate::http::problem::{LateBodyProblem, PlacesProblem};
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

    /// As [`Self::op`], for an operation that works on a card statement: its requests take one
    /// of the few places for that before anything else, their body included
    /// (`places/statements.rs`).
    #[must_use]
    pub(super) fn op_on_statement(
        mut self,
        class: Class,
        routes: UtoipaMethodRouter<AppState>,
    ) -> Self {
        for (path, method, _) in operations(&routes.1) {
            self.classes.work_on_statements(path, method);
        }
        self.op(class, routes)
    }

    /// As [`Self::op_on_statement`], for an operation whose body holds the file: it may have up
    /// to `limit` bytes instead of [`BODY_LIMIT`].
    #[must_use]
    pub(super) fn op_with_statement(
        mut self,
        class: Class,
        routes: UtoipaMethodRouter<AppState>,
        limit: usize,
    ) -> Self {
        for path in routes.1.paths.keys() {
            self.classes.limit_body(path, limit);
        }
        // Inside the limit of the whole router, so it is the one that holds.
        self.op_on_statement(class, routes.layer(DefaultBodyLimit::max(limit)))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the one place an API operation is routed, with its class"
    )]
    fn add(mut self, class: Class, routes: UtoipaMethodRouter<AppState>) -> Self {
        let mut added = 0;
        for (path, method, id) in operations(&routes.1) {
            self.classes.add_operation(path, method, id, class);
            added += 1;
        }
        debug_assert_eq!(added, 1, "one class is for one operation");
        self.router = self.router.routes(routes);
        self
    }

    /// The routes, limited to [`BODY_LIMIT`] bytes of body, and the document describing
    /// them.
    pub(super) fn split(self) -> (Routes, OpenApi) {
        let (router, mut document) = self.router.split_for_parts();
        document_what_layers_answer(&mut document, &self.classes);
        let classed = Routes::classed(router, self.classes);
        (classed.body_limit(BODY_LIMIT), document)
    }
}

/// The operations of `paths`: the path, method and `operationId` of each.
fn operations(paths: &Paths) -> impl Iterator<Item = (&str, Method, &str)> {
    paths.paths.iter().flat_map(|(path, item)| {
        [
            (Method::GET, &item.get),
            (Method::PUT, &item.put),
            (Method::POST, &item.post),
            (Method::PATCH, &item.patch),
            (Method::DELETE, &item.delete),
        ]
        .into_iter()
        .filter_map(move |(method, operation)| {
            let id = operation.as_ref()?.operation_id.as_deref()?;
            Some((path.as_str(), method, id))
        })
    })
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

/// Documents what a layer answers for the operations: a late body, on each that takes one, and
/// the refusals for want of a place, on each that takes any.
fn document_what_layers_answer(document: &mut OpenApi, classes: &Classes) {
    for path in document.paths.paths.values_mut() {
        let operations = [
            &mut path.get,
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
            let id = operation.operation_id.as_deref();
            let class = id.and_then(|id| classes.of_operation(id));
            if class != Some(Class::Open) {
                document_places(operation);
            }
        }
    }
}

/// Adds [`PlacesProblem`] to the operation's answers, beside what it says of the same status.
fn document_places(operation: &mut Operation) {
    let answers = &mut operation.responses.responses;
    for (status, refusal) in PlacesProblem::responses() {
        match (answers.get_mut(&status), refusal) {
            (Some(RefOr::T(own)), RefOr::T(refusal)) => {
                own.description = format!("{} Or {}", own.description, refusal.description);
            }
            (_, refusal) => {
                answers.insert(status, refusal);
            }
        }
    }
}

impl Default for ApiRouter {
    fn default() -> Self {
        Self::new()
    }
}
