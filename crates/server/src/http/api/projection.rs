//! `/api/v1/cash-projection`: where each currency's cash is heading over the next 3 months.

use axum::Json;
use axum::extract::State;
use coffer_domain::forecast::CashProjection;
use serde::Deserialize;
use utoipa::IntoParams;

use super::extract::TypedQuery;
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};

/// How much of the cash projection to answer.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ProjectionQuery {
    /// Whether to answer each currency's line day by day. `false` leaves every `days` empty and
    /// changes nothing else: enough for the low point and its causes, in a much shorter answer.
    #[param(default = true)]
    pub days: Option<bool>,
}

/// The cash projection.
#[utoipa::path(
    get,
    path = "/api/v1/cash-projection",
    operation_id = "getCashProjection",
    tag = tags::FORECAST,
    description = "Where each currency's cash is heading over the next 3 months if the plan \
                   holds, day by day, and its low point. The window runs from `as_of`, the \
                   household's today, to `through`, the day before the same day 3 months on.\n\n\
                   The line starts from the cash the forecast counts, less what this month's \
                   budgets still need (all of it today, since when it is spent is unknown), \
                   less what bills and one-offs dated before today still owe, less what is due \
                   today, less what goals have set aside so far. Each day after takes off the \
                   planned outflows due that day and what goals set aside that day, and adds \
                   planned income due that day, whatever the forecast's `include_income` setting \
                   says. A later month's budgets all come off on its first day, whatever their \
                   date, and the last month's do in full even when `through` comes before that \
                   date: the line may read low for it, never high. A bill paid, matched up to 7 \
                   days early or settled (`settlePlanItem`) needs nothing. Income due today isn't \
                   added, since a balance may already show it, nor is income expected in an \
                   account that doesn't count as cash, or in a currency held only on a card. So \
                   `projected` is the cash nothing has claimed: negative when it falls short.\n\n\
                   Income that already arrived, matched to a deposit up to 7 days early, is in the \
                   balance and isn't added again: the `payments` of the forecast's items \
                   (`getForecast`) say what was taken as arrived, and by which deposit. The \
                   caution `income_due_soon` names each planned income due within 7 days after \
                   today that no deposit was matched to, and a later one when an earlier deposit \
                   matched to nothing may be it. It is still added on its date, so if it has come \
                   the line reads too high by its amount from then on: check whether it has \
                   already arrived.\n\n\
                   `low_point` is the earliest day of the lowest `projected`. Its `causes` are \
                   what took the line down to it since its last peak, largest first and at most \
                   3: the planned outflows due since, each with its date (`on`), and what each \
                   goal set aside since. The peak is the latest day of the highest `projected` \
                   before the low point; when no day is above the cash available, it is that \
                   cash, and late bills and what this month's budgets still need count too. \
                   `causes` is empty only when nothing lowered the line. The emergency fund is \
                   beside the line, never taken off it: `dips_into_emergency_fund` says whether \
                   the low point is below `emergency_fund_target`. Without a target it is false, \
                   with the caution `emergency_fund_not_set`, even for a low point below 0.\n\n\
                   Currencies are never added together or converted: each has its own row, \
                   sorted by currency. A blocker leaves a currency without a line (`days` is \
                   empty and `low_point` is `null`): an account without a balance blocks its own \
                   currency, `no_counted_account_in_currency` blocks one with no open account \
                   that counts as cash, and `no_counted_accounts` blocks all of them. `status` is \
                   `unavailable` when no currency has a line, `provisional` with any blocker or \
                   caution, and `firm` otherwise. The other cautions are those of a 3-month \
                   forecast that counts income, as `getForecast` describes them, without \
                   `cash_dips_below_emergency_fund`, which the low point says to the day.\n\n\
                   Needs `read`; a token with account grants also needs `all` at `transactions`, \
                   since the answer sums every account. The refusal is the same whatever exists.",
    security(("bearer" = [])),
    params(ProjectionQuery),
    responses(
        (status = 200, description = "The cash projection, even when a currency has no line: \
                                      see `status`.",
         body = CashProjection),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<ProjectionQuery>,
) -> Result<Json<CashProjection>, Problem> {
    let mut projection = state.ledger.cash_projection(&actor).await?;
    if query.days == Some(false) {
        for row in &mut projection.currencies {
            row.days.clear();
        }
    }
    Ok(Json(projection))
}
