//! The JSON API, version 1. Bearer tokens only (see `extract::ApiActor`).
//! Every route is added through `ApiRouter` (`router.rs`), so the OpenAPI
//! document describes exactly what is routed.

mod accounts;
mod app_sessions;
mod audit;
mod buckets;
mod categories;
mod changes;
pub(crate) mod connections;
mod covers;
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
mod transactions;
mod transfer_links;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse as _, Response};
use utoipa_axum::routes;

use self::router::ApiRouter;
pub(super) use self::state_tags::TagSlot;
use super::AppState;
use super::extract::from_the_app;
use super::pages::in_api;
use super::problem::{Problem, ProblemCode};

/// Every API route. The application router merges nothing else under
/// `/api`.
pub(super) fn router(state: &AppState) -> Router<AppState> {
    let tags = from_fn_with_state(state.clone(), state_tags::tag);
    routes().split().0.route_layer(tags)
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

/// Every API operation, routed and documented.
fn routes() -> ApiRouter {
    ApiRouter::new()
        .op(routes!(changes::get))
        .op(routes!(app_sessions::create))
        .op_untagged(routes!(app_sessions::get, app_sessions::end))
        .op_untagged(routes!(me::me))
        .op(routes!(household::get, household::update))
        .op(routes!(
            household::set_emergency_fund,
            household::remove_emergency_fund
        ))
        .op(routes!(household::list_thresholds))
        .op(routes!(household::set_thresholds))
        .op(routes!(members::list))
        .op(routes!(audit::list))
        .op(routes!(accounts::list, accounts::create))
        .op(routes!(accounts::get, accounts::update))
        .op(routes!(accounts::list_balances))
        .op(routes!(accounts::set_balance, accounts::remove_balance))
        .op(routes!(categories::list, categories::create))
        .op(routes!(categories::update))
        .op(routes!(categories::create_group))
        .op(routes!(categories::update_group))
        .op(routes!(rules::list, rules::create))
        .op(routes!(rules::get, rules::update, rules::delete))
        .op(routes!(rules::dry_run))
        .op(routes!(rules::apply))
        .op(routes!(rules::undo))
        .op(routes!(transactions::list, transactions::create))
        .op(routes!(transactions::review_count))
        .op(routes!(transactions::batch))
        .op(routes!(transactions::merge))
        .op(routes!(transactions::unmerge))
        .op(routes!(transactions::dismiss_duplicate))
        .op(routes!(
            transactions::get,
            transactions::update,
            transactions::delete
        ))
        .op(routes!(transfer_links::create))
        .op(routes!(transfer_links::get, transfer_links::remove))
        .op(routes!(transfer_links::candidates))
        .op(routes!(plan_items::list, plan_items::create))
        .op(routes!(
            plan_items::get,
            plan_items::update,
            plan_items::delete
        ))
        .op(routes!(plan_items::settle, plan_items::unsettle))
        .op(routes!(covers::list, covers::create))
        .op(routes!(covers::delete))
        .op(routes!(forecast::get))
        .op(routes!(forecast::what_if))
        .op(routes!(free_money::get))
        .op(routes!(buckets::get))
        .op(routes!(needs_a_look::get))
        .op(routes!(projection::get))
        .op(routes!(future::get))
        .op(routes!(future::update_settings))
        .op(routes!(reports::plan_vs_actual))
        .op(routes!(reports::net_worth))
        .op(routes!(spending::get))
        .op(routes!(spending_comparison::get))
        .op(routes!(fx::coverage))
        .op(routes!(fx::rates))
        .op(routes!(fx::manual_rates))
        .op(routes!(fx::set_manual_rate, fx::remove_manual_rate))
        .op_untagged(routes!(connections::list))
        .op(routes!(connections::remove))
        .op(routes!(connections::create_simplefin))
        .op(routes!(connections::reconnect_simplefin))
        .op(routes!(connections::sync))
        .op(routes!(connections::list_runs))
        .op(routes!(provider_accounts::list))
        .op(routes!(provider_accounts::bind))
        .op(routes!(provider_accounts::unbind_preview))
        .op(routes!(provider_accounts::unbind))
        .op(routes!(provider_accounts::create_account))
        .op(routes!(provider_accounts::dismiss))
        .op(routes!(provider_accounts::restore))
        .op(routes!(server::get))
        .op(routes!(openapi::serve))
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
