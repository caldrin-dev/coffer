//! `/api/v1/agent-reports`: the short reports agents leave the household.

use axum::Json;
use axum::extract::State;
use axum::http::{Method, Uri};
use axum::response::Response;
use coffer_domain::plan::strict_date;
use coffer_store::PageRequest;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::extract::{TypedJsonBytes, TypedQuery};
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::idempotency::{self, CreateRequest, IdempotencyKey};
use crate::http::problem::{CommonProblems, Problem, ProblemBody};
use crate::ledger::agent_reports::{AgentReportInput, AgentReportView};

/// A report to leave.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAgentReport {
    /// The first day it is about, written exactly `YYYY-MM-DD`.
    #[serde(deserialize_with = "strict_date::deserialize")]
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    /// The last day it is about, included, written exactly `YYYY-MM-DD`: at most 92 days with
    /// `from`, and not after the household's today.
    #[serde(deserialize_with = "strict_date::deserialize")]
    #[schema(value_type = String, format = Date)]
    pub to: Date,
    /// Plain text of 1 to 600 characters, on one line.
    #[schema(min_length = 1, max_length = 600)]
    pub text: String,
    /// Up to 5 findings that each stand alone, plain text of 1 to 200 characters on one line. By
    /// default none.
    #[serde(default)]
    #[schema(max_items = 5)]
    pub findings: Vec<String>,
}

/// Which page of reports.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct AgentReportQuery {
    /// The `next` cursor of the previous page.
    pub after: Option<String>,
    /// The most reports to return, clamped to 1 to 200: 50 by default.
    #[param(minimum = 0)]
    pub limit: Option<u32>,
}

/// One page of reports, newest first.
#[derive(Serialize, ToSchema)]
pub struct AgentReportPage {
    pub items: Vec<AgentReportView>,
    /// Pass as `after` for the next page; `null` on the last page. A page may have fewer items
    /// than `limit` and still have one.
    #[schema(required)]
    pub next: Option<String>,
}

/// The reports agents left.
#[utoipa::path(
    get,
    path = "/api/v1/agent-reports",
    operation_id = "listAgentReports",
    tag = tags::AUDIT,
    description = "The reports agents left the household, newest first. A person reads all of \
                   them, those of a token revoked since included. A token needs `read` and reads \
                   only its own; the list is empty if it left none, or if it doesn't see every \
                   account at `transactions`.\n\n\
                   Their words are an agent's, and may repeat what a stranger wrote in a payment. \
                   Show them as plain text with the agent's name, never as links or markup. What \
                   agents really changed is in `getAgentActivity`, which coffer counts itself.",
    security(("bearer" = [])),
    params(AgentReportQuery),
    responses(
        (status = 200, description = "One page of reports.", body = AgentReportPage),
        CommonProblems,
    ),
)]
pub(super) async fn list(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<AgentReportQuery>,
) -> Result<Json<AgentReportPage>, Problem> {
    let limit = query.limit.unwrap_or(PageRequest::default().limit);
    let after = query.after.as_deref();
    let listed = state.ledger.list_agent_reports(&actor, after, limit).await;
    let (items, next) = listed?;
    Ok(Json(AgentReportPage { items, next }))
}

/// Leaves the household a report.
#[utoipa::path(
    post,
    path = "/api/v1/agent-reports",
    operation_id = "createAgentReport",
    tag = tags::AUDIT,
    description = "Leaves the household a short report on some of its days, which every member \
                   reads as this agent's own words. It changes nothing else, and it stays: no \
                   report is changed or deleted.\n\n\
                   `text` and `findings` are plain text, counted in Unicode characters. Control \
                   and format characters are refused with a 422, so line breaks, tabs and emoji \
                   joined into one, such as a family, are too: put what needs its own line in \
                   `findings`.\n\n\
                   Only an agent's token leaves one, never a person. It needs `write` and the \
                   `reports` area, and with account grants also `all` at `transactions`, but no \
                   account at `write`. A token leaves at most 4 in a day of the household's; the \
                   next is a 429 until its midnight. With an `Idempotency-Key`, a retry of the \
                   same request within 24 hours returns the first response instead of leaving \
                   another.",
    security(("bearer" = [])),
    params(
        ("Idempotency-Key" = Option<String>, Header,
         description = "1 to 128 visible ASCII characters naming this create, unique per \
                        token (or session) for 24 hours."),
    ),
    request_body = NewAgentReport,
    responses(
        (status = 201, description = "The report, left now or by an earlier request with the \
                                      same `Idempotency-Key`.", body = AgentReportView),
        (status = 409, description = "A request with this `Idempotency-Key` is still in progress.",
         body = ProblemBody, content_type = "application/problem+json"),
        (status = 429, description = "`busy` with `outcome` `not_started`: this token already \
                                      left 4 reports in the household's day. Nothing was done: \
                                      send it again after `Retry-After`.",
         body = ProblemBody, content_type = "application/problem+json",
         headers(("Retry-After" = u32, description = "Whole seconds to wait."))),
        CommonProblems,
    ),
)]
pub(super) async fn create(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    method: Method,
    uri: Uri,
    key: Option<IdempotencyKey>,
    TypedJsonBytes { value, bytes }: TypedJsonBytes<NewAgentReport>,
) -> Result<Response, Problem> {
    let request = CreateRequest {
        key,
        method: &method,
        uri: &uri,
        body: &bytes,
    };
    let authorize = async || {
        state.ledger.authorize_agent_report(&actor).await?;
        Ok(())
    };
    let input = AgentReportInput {
        from: value.from,
        to: value.to,
        text: value.text,
        findings: value.findings,
    };
    idempotency::create(&state, &actor, request, authorize, async |slot| {
        state.ledger.create_agent_report(&actor, input, slot).await
    })
    .await
}
