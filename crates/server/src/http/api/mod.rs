//! The JSON API, version 1. Bearer tokens only (see `extract::ApiActor`).
//! Every route is added through `ApiRouter` (`router.rs`), so the OpenAPI
//! document describes exactly what is routed.

mod accounts;
mod agent_activity;
mod agent_questions;
mod agent_reports;
mod app_sessions;
mod audit;
mod bill_answers;
mod bill_names;
mod bills;
mod buckets;
mod buyers;
mod categories;
mod changes;
mod coming;
pub(crate) mod connections;
mod covers;
mod currencies;
mod explain;
pub mod extract;
mod forecast;
mod free_money;
mod future;
mod fx;
mod household;
pub(super) mod mcp;
mod me;
mod members;
mod needs_a_look;
pub mod openapi;
mod plan_items;
mod projection;
mod provider_accounts;
mod reports;
mod router;
mod rules;
mod server;
mod spending;
mod spending_comparison;
mod state_tags;
mod statement_imports;
mod transactions;
mod transfer_links;

use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse as _, Response};
use utoipa_axum::routes;

use self::router::ApiRouter;
pub(super) use self::state_tags::TagSlot;
pub(super) use self::statement_imports::takes_statements;
use super::AppState;
use super::extract::from_the_app;
use super::pages::in_api;
use super::problem::{Problem, ProblemCode};
use super::routes::{Class, Place, Routes};

/// Every API route. The application router merges nothing else under
/// `/api`.
pub(super) fn router(state: &AppState) -> Routes {
    let tags = from_fn_with_state(state.clone(), state_tags::tag);
    let (router, classes) = routes().split().0.into_parts();
    Routes::classed(router.route_layer(tags), classes)
}

/// Keeps every answer to the phone app that says nothing else about it out of any cache: a
/// refusal, a write's, and what follows the clock. An agent's answers are left as they are.
pub(super) async fn never_stored(request: Request, next: Next) -> Response {
    let for_the_app = in_api(request.uri()) && from_the_app(request.headers());
    let mut response = next.run(request).await;
    if for_the_app {
        response
            .headers_mut()
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static("no-store"));
    }
    response
}

/// `router` with net worth: what it is, and why it moved.
fn with_net_worth(router: ApiRouter) -> ApiRouter {
    router
        .op(Class::Report, routes!(reports::net_worth))
        .op(Class::Report, routes!(reports::net_worth_change))
}

/// `router` with what the agents did, what they say of it, and what they ask.
fn with_agents(router: ApiRouter) -> ApiRouter {
    router
        .op(Class::Report, routes!(agent_activity::get))
        .op(Class::Read, routes!(agent_reports::list))
        .op(Class::Write, routes!(agent_reports::create))
        .op(Class::Read, routes!(agent_questions::list))
        .op(Class::Write, routes!(agent_questions::create))
        .op(Class::Write, routes!(agent_questions::answer))
}

/// `router` with the connections to banks and the accounts they report.
fn with_connections(router: ApiRouter) -> ApiRouter {
    use Class::{Read, Write};
    // Asks a provider and changes a connection, so it takes one of the provider's places.
    let provider = Class::Provider(Place::Taken);

    router
        .op_untagged(Read, routes!(connections::list))
        .op(provider, routes!(connections::remove))
        .op(provider, routes!(connections::create_simplefin))
        .op(provider, routes!(connections::reconnect_simplefin))
        .op(Write, routes!(connections::sync))
        .op(Read, routes!(connections::list_runs))
        .op(Read, routes!(provider_accounts::list))
        .op(Write, routes!(provider_accounts::bind))
        .op(Read, routes!(provider_accounts::unbind_preview))
        .op(Write, routes!(provider_accounts::unbind))
        .op(Write, routes!(provider_accounts::create_account))
        .op(Write, routes!(provider_accounts::dismiss))
        .op(Write, routes!(provider_accounts::restore))
}

/// `router` with the card statements people share.
fn with_statements(router: ApiRouter) -> ApiRouter {
    use Class::{Read, Report, ReportingWrite};
    use statement_imports::BODY_LIMIT;

    router
        .op(Read, routes!(statement_imports::list))
        .op_with_statement(
            ReportingWrite,
            routes!(statement_imports::import),
            BODY_LIMIT,
        )
        .op_with_statement(Report, routes!(statement_imports::preview), BODY_LIMIT)
        .op(Report, routes!(statement_imports::get))
        .op_on_statement(Report, routes!(statement_imports::undo_preview))
        .op_on_statement(ReportingWrite, routes!(statement_imports::undo))
}

/// Every API operation, routed and documented.
fn routes() -> ApiRouter {
    use Class::{Long, Open, Read, Report, ReportingWrite, Write};

    with_agents(with_connections(with_statements(with_net_worth(
        ApiRouter::new(),
    ))))
    .op(Class::HeldRead, routes!(changes::get))
    .op(Open, routes!(app_sessions::create))
    .op_untagged(Read, routes!(app_sessions::get))
    .op(Open, routes!(app_sessions::end))
    .op_untagged(Read, routes!(me::me))
    .op(Read, routes!(currencies::list))
    .op(Read, routes!(household::get))
    .op(Write, routes!(household::update))
    .op(Write, routes!(household::set_emergency_fund))
    .op(Write, routes!(household::remove_emergency_fund))
    .op(Read, routes!(household::list_thresholds))
    .op(Write, routes!(household::set_thresholds))
    .op(Read, routes!(members::list))
    .op(Read, routes!(audit::list))
    .op(Read, routes!(accounts::list))
    .op(Write, routes!(accounts::create))
    .op(Read, routes!(accounts::get))
    .op(Write, routes!(accounts::update))
    .op(Read, routes!(accounts::list_balances))
    .op(Write, routes!(accounts::set_balance))
    .op(Write, routes!(accounts::remove_balance))
    .op(Report, routes!(buyers::list))
    .op(ReportingWrite, routes!(buyers::set))
    .op(Write, routes!(buyers::set_holders))
    .op(Read, routes!(categories::list))
    .op(Write, routes!(categories::create))
    .op(Write, routes!(categories::update))
    .op(Write, routes!(categories::create_group))
    .op(Write, routes!(categories::update_group))
    .op(Read, routes!(rules::list))
    .op(Write, routes!(rules::create))
    .op(Read, routes!(rules::get))
    .op(Write, routes!(rules::update))
    .op(Write, routes!(rules::delete))
    .op(Report, routes!(rules::dry_run))
    .op(Long, routes!(rules::apply))
    .op(Long, routes!(rules::undo))
    .op(Read, routes!(transactions::list))
    .op(Write, routes!(transactions::create))
    .op(Read, routes!(transactions::review_count))
    .op(Write, routes!(transactions::batch))
    .op(Write, routes!(transactions::merge))
    .op(Write, routes!(transactions::unmerge))
    .op(Write, routes!(transactions::dismiss_duplicate))
    .op(Read, routes!(transactions::get))
    .op(Write, routes!(transactions::update))
    .op(Write, routes!(transactions::delete))
    .op(Write, routes!(transfer_links::create))
    .op(Read, routes!(transfer_links::get))
    .op(Write, routes!(transfer_links::remove))
    .op(Read, routes!(transfer_links::candidates))
    .op(Read, routes!(plan_items::list))
    .op(Write, routes!(plan_items::create))
    .op(Read, routes!(plan_items::get))
    .op(Write, routes!(plan_items::update))
    .op(Write, routes!(plan_items::delete))
    .op(Write, routes!(plan_items::settle))
    .op(Write, routes!(plan_items::unsettle))
    .op(Report, routes!(bills::list))
    .op(ReportingWrite, routes!(bill_answers::answer))
    .op(ReportingWrite, routes!(bill_answers::undo))
    .op(Report, routes!(bill_names::list))
    .op(Write, routes!(bill_names::set))
    .op(Read, routes!(covers::list))
    .op(ReportingWrite, routes!(covers::create))
    .op(Write, routes!(covers::delete))
    .op(Report, routes!(forecast::get))
    .op(Report, routes!(forecast::what_if))
    .op(Report, routes!(free_money::get))
    .op(Report, routes!(buckets::get))
    .op(Report, routes!(needs_a_look::get))
    .op(Report, routes!(projection::get))
    .op(Report, routes!(coming::get))
    .op(Report, routes!(future::get))
    .op(Write, routes!(future::update_settings))
    .op(Report, routes!(reports::plan_vs_actual))
    .op(Report, routes!(spending::get))
    .op(Report, routes!(spending_comparison::get))
    .op(Read, routes!(fx::coverage))
    .op(Read, routes!(fx::rates))
    .op(Read, routes!(fx::manual_rates))
    .op(Write, routes!(fx::set_manual_rate))
    .op(Write, routes!(fx::remove_manual_rate))
    .op(Open, routes!(server::get))
    .op(Open, routes!(openapi::serve))
}

/// Gives every routing failure under `/api` (no such route, wrong method) a
/// problem body, answered the same with or without a token.
pub(super) async fn problem_bodies(request: Request, next: Next) -> Response {
    let in_api = in_api(request.uri());
    let response = next.run(request).await;
    if !in_api || response.headers().contains_key(header::CONTENT_TYPE) {
        return response;
    }
    let problem = match response.status() {
        StatusCode::NOT_FOUND => Problem::not_found(),
        StatusCode::METHOD_NOT_ALLOWED => Problem::new(
            StatusCode::METHOD_NOT_ALLOWED,
            ProblemCode::MethodNotAllowed,
            "Method not allowed",
        ),
        _ => return response,
    };
    let mut replaced = problem.into_response();
    if let Some(allow) = response.headers().get(header::ALLOW) {
        replaced.headers_mut().insert(header::ALLOW, allow.clone());
    }
    replaced
}
