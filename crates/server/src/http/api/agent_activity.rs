//! `GET /api/v1/agent-activity`: how much each agent changed.

use axum::Json;
use axum::extract::State;
use coffer_domain::plan::strict_date;
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::IntoParams;

use super::extract::TypedQuery;
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};
use crate::ledger::agent_activity::AgentActivityReport;

/// Which days.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct AgentActivityQuery {
    /// The first day, written exactly `YYYY-MM-DD`.
    #[serde(deserialize_with = "strict_date::deserialize")]
    #[param(value_type = String, format = Date)]
    pub from: Date,
    /// The last day, included, written exactly `YYYY-MM-DD`: at most 92 days with `from`.
    #[serde(deserialize_with = "strict_date::deserialize")]
    #[param(value_type = String, format = Date)]
    pub to: Date,
}

/// What the agents changed.
#[utoipa::path(
    get,
    path = "/api/v1/agent-activity",
    operation_id = "getAgentActivity",
    tag = tags::AUDIT,
    description = "How many changes each agent made from `from` through `to`, by kind. coffer \
                   counts them from its audit log, so they are what was done and not what an agent \
                   says it did. The days are the household's, in the time zone it has now.\n\n\
                   What a person did isn't counted, nor what coffer did by itself, such as a sync \
                   or a bill it matched with a payment. A batch counts each thing it changed: a \
                   rule run on 40 transactions is 40, and an answer for 3 bills is 3. What goes \
                   with a change isn't another one: a merge is 1, whatever it moves, and so is \
                   unbinding a bank account, whatever it deletes. What an answer says of a whole \
                   item is 1, or nothing beside bills it names. One call is 2 when it makes two \
                   changes: an answer that changes the plan too, as that an item ended or costs \
                   something else now (1 in `bills`, 1 in `plan`), and creating an account for a \
                   bank's account, which binds it too (2 in `accounts`). A change taken \
                   back later still counts, and so does taking it back. An agent that changed \
                   nothing isn't listed. For each change by itself, `listAudit` with `agent`.\n\n\
                   Needs what `listAudit` needs: `read`, and for a token with account grants also \
                   `all` at `transactions`.",
    security(("bearer" = [])),
    params(AgentActivityQuery),
    responses(
        (status = 200, description = "What each agent changed.", body = AgentActivityReport),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<AgentActivityQuery>,
) -> Result<Json<AgentActivityReport>, Problem> {
    let AgentActivityQuery { from, to } = query;
    Ok(Json(state.ledger.agent_activity(&actor, from, to).await?))
}
