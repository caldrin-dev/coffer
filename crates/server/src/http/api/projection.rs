//! `/api/v1/cash-projection`: where each currency's cash is heading over the next 3 months.

use axum::Json;
use axum::extract::State;
use coffer_domain::forecast::CashProjection;

use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};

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
                   says. A bill paid, matched up to 7 days early or settled (`settlePlanItem`) \
                   needs nothing. Income due today isn't added, since a balance may already show \
                   it, nor is income expected in an account that doesn't count as cash. So \
                   `projected` is the cash nothing has claimed: negative when it falls short.\n\n\
                   `low_point` is the earliest day of the lowest `projected`, with the planned \
                   outflows due that day in `causes`, largest first and at most 3: none when it \
                   is today, or when only goals' set-aside grew that day. The emergency fund is \
                   beside the line, never taken off it: `dips_into_emergency_fund` says whether \
                   the low point is below `emergency_fund_target`, and is false without a \
                   target.\n\n\
                   Currencies are never added together or converted: each has its own row, \
                   sorted by currency. A blocker leaves a currency without a line (`days` is \
                   empty and `low_point` is `null`): an account without a balance blocks its own \
                   currency, and no account counting as cash blocks all of them. `status` is \
                   `unavailable` when no currency has a line, `provisional` with any blocker or \
                   caution, and `firm` otherwise. The cautions are those of a 3-month forecast \
                   that counts income, as `getForecast` describes them, without \
                   `cash_dips_below_emergency_fund`, which the low point says to the day.\n\n\
                   Needs `read`; a token with account grants also needs `all` at `transactions`, \
                   since the answer sums every account. The refusal is the same whatever exists.",
    security(("bearer" = [])),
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
) -> Result<Json<CashProjection>, Problem> {
    Ok(Json(state.ledger.cash_projection(&actor).await?))
}
