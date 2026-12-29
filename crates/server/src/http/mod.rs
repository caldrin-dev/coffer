//! The HTTP layer: the router, request authentication, error bodies and the
//! server-rendered pages.
//!
//! Origin rule: every routed, state-changing (non-GET/HEAD/OPTIONS) request
//! outside `/api/` must carry an `Origin` equal to the public origin. It is
//! enforced here, once, over the whole router, so a new cookie-authenticated
//! route cannot forget it. `/api/` routes take bearer tokens only, which a
//! browser never attaches on its own, so they are exempt. So are `/mcp`, which
//! takes the same tokens and has the origin rule its protocol asks for, and
//! `browser_reports`, which uses no session and has an origin rule of its own.

pub mod api;
mod browser_reports;
pub(crate) mod busy;
pub mod extract;
mod health;
pub mod idempotency;
mod late_body;
mod outcome;
mod pages;
mod panic_answer;
mod places;
pub mod problem;
pub(crate) mod routes;
mod static_files;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;

use coffer_domain::time::Clock;
use coffer_store::Store;

use self::idempotency::RequestHasher;
pub(crate) use self::late_body::BODY_TIME;
use self::places::Taking;
use self::routes::{Classes, Routes};
use crate::appearance::Appearance;
use crate::auth::{AccessResolver, AgentTokens, Identity, Sessions};
use crate::config::Config;
use crate::fx::FxService;
use crate::ledger::Ledger;
use crate::places::Places;
use crate::sync::engine::SyncService;
use crate::sync::statements::StatementImports;

/// Shared state of every handler.
#[derive(Clone)]
pub struct AppState {
    /// What the API's answers are tagged with. One for the server's life.
    pub household_state: Arc<crate::household_state::HouseholdState>,
    pub sessions: Arc<Sessions>,
    pub agent_tokens: Arc<AgentTokens>,
    pub identity: Arc<Identity>,
    pub appearance: Arc<Appearance>,
    pub ledger: Arc<Ledger>,
    /// The only source of account access.
    pub access: Arc<AccessResolver>,
    /// Connections, sync runs and provider accounts.
    pub sync: Arc<SyncService>,
    /// Card statements. One for the server's life: it lets one import run at a time, and so many
    /// previews.
    pub statements: Arc<StatementImports>,
    /// Exchange rates and the daily table's days.
    pub fx: Arc<FxService>,
    /// Hashes requests made with an `Idempotency-Key`.
    pub idempotency: Arc<RequestHasher>,
    /// The places requests run in.
    pub places: Arc<Places>,
    pub store: Store,
    pub config: Config,
    pub clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState").finish_non_exhaustive()
    }
}

/// The application router.
pub fn router(state: AppState) -> Router {
    router_within(state, BODY_TIME)
}

/// The application router, giving a request's body `body_time` to arrive.
pub(crate) fn router_within(state: AppState, body_time: Duration) -> Router {
    let (router, classes) = routes(&state).into_parts();
    layered(router, classes, state, body_time)
}

/// The application router with `extra` routes among its own, under the same
/// layers: how a test reaches a route production must never have.
#[cfg(feature = "testkit")]
pub fn router_with_test_routes(state: AppState, extra: Router<AppState>) -> Router {
    let (router, classes) = routes(&state).into_parts();
    layered(router.merge(extra), classes, state, BODY_TIME)
}

/// What a token asks of [`router_with_test_work`] for work with the places of a plain read.
#[cfg(feature = "testkit")]
pub const TEST_READ: &str = "/api/test-read";
/// The same with the places of a report.
#[cfg(feature = "testkit")]
pub const TEST_REPORT: &str = "/api/test-report";

/// The application router, where `handler` answers `GET` [`TEST_READ`] and [`TEST_REPORT`]: how
/// a test sees who runs at once, and when their places come back.
#[cfg(feature = "testkit")]
pub fn router_with_test_work<H, T>(state: AppState, handler: H) -> Router
where
    H: axum::handler::Handler<T, AppState>,
    T: 'static,
{
    let read = routes::get(routes::Class::Read, handler.clone());
    let report = routes::get(routes::Class::Report, handler);
    let (router, classes) = routes(&state)
        .route(TEST_READ, read)
        .route(TEST_REPORT, report)
        .into_parts();
    layered(router, classes, state, BODY_TIME)
}

/// Each MCP tool's name with the `operationId` of the operation it calls, read from the
/// tools themselves: how a test ties a tool to its operation without a table of its own.
#[cfg(feature = "testkit")]
#[must_use]
pub fn mcp_tool_operations() -> Vec<(&'static str, &'static str)> {
    api::mcp::operations_for_tests()
}

/// Every route's method, path and class, as the server routes them.
#[cfg(feature = "testkit")]
#[must_use]
pub fn route_classes(state: &AppState) -> Vec<(String, String, &'static str)> {
    routes(state)
        .classes()
        .all()
        .map(|(path, method, class)| (method.to_string(), path.to_owned(), class.word()))
        .collect()
}

/// Each MCP tool's name with the class a call of it has.
#[cfg(feature = "testkit")]
#[must_use]
pub fn mcp_tool_classes(state: &AppState) -> Vec<(&'static str, &'static str)> {
    api::mcp::classes_for_tests(routes(state).classes())
}

fn routes(state: &AppState) -> Routes {
    let api = api::router(state);
    let mcp = api::mcp::router(state, api.classes());
    api.merge(mcp)
        .merge(health::router())
        .merge(browser_reports::routes(state))
        .merge(pages::router(&state.config))
        .merge(static_files::router())
        .fallback(pages::fallback)
}

fn layered(
    router: Router<AppState>,
    classes: Classes,
    state: AppState,
    body_time: Duration,
) -> Router {
    let taking = Taking {
        state: state.clone(),
        classes: Arc::new(classes),
    };
    router
        // Innermost, so a request refused by its origin takes no place, and a refusal gets the
        // error page or problem of its path. Within the body's deadline, since it reads it.
        .layer(axum::middleware::from_fn_with_state(taking, places::take))
        // Within the origin's check, so a request it refuses isn't waited for.
        .layer(axum::middleware::from_fn_with_state(
            body_time,
            late_body::limit,
        ))
        // Inside what draws the error pages, and around the late body's own answer.
        .layer(axum::middleware::from_fn(outcome::say_when_unknown))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            pages::require_same_origin,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            pages::render_error_pages,
        ))
        .layer(axum::middleware::from_fn(api::problem_bodies))
        // Around every other layer, so a panic in one of them is caught too.
        .layer(panic_answer::catch_panics())
        .layer(axum::middleware::from_fn(panic_answer::answer))
        .layer(axum::middleware::from_fn(api::never_stored))
        // Outermost, so every response gets the headers, `/api` problems and
        // the answer to a panic included.
        .layer(axum::middleware::map_response(pages::security_headers))
        .with_state(state)
}
