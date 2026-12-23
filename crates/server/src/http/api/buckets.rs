//! `/api/v1/buckets`: what each bill, budget and goal planned, spent and has left in a month.

use axum::Json;
use axum::extract::State;
use coffer_domain::forecast::Buckets;

use super::extract::TypedQuery;
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};
use crate::ledger::buckets::BucketsQuery;

/// A month's buckets.
#[utoipa::path(
    get,
    path = "/api/v1/buckets",
    operation_id = "getBuckets",
    tag = tags::FORECAST,
    description = "For one month, what each planned outflow planned, spent and has left. This \
                   month is answered as of today, and one of the 36 months before it as of its \
                   last day, with the plan in force that month (a one-off as it is now); a later \
                   or older month is 422.\n\n\
                   Every outflow with an occurrence in the month is a bucket. `left` is what it \
                   still needs and `over` how far spending went past the plan, neither below 0. A \
                   `bill` or `one_off` is spent by the payment matched to it, as the forecast \
                   matches them, even one posted in the month after; one paid for less than \
                   planned, settled or skipped has nothing left. A `budget` is spent by its \
                   category's spending, less what bills took. Each purchase counts on one budget: \
                   those sharing a category are used up in date order, budgets that repeat monthly \
                   or more often first, and the last one carries what is past them all.\n\n\
                   A budget that repeats less often than monthly answers for its whole `period`, \
                   in whole calendar months, with what was spent in it through `as_of`. `period` is \
                   `null` on any other bucket. `pace`, for this month's other budgets only, \
                   compares the share of the month gone by with the share of the plan spent, in \
                   thousandths.\n\n\
                   `goals` are listed apart, each with what it should have set aside by `as_of`. \
                   `totals` adds the buckets up per currency, goals left out, and mixes periods \
                   when a budget has its own. Currencies are never added together or converted. \
                   `emergency_funds` and each total's `free_money` are this month's only, as \
                   `getFreeMoney` answers them, and `null` for a past month.\n\n\
                   Spending counts as far as the accounts' balances on `as_of` show it, as in the \
                   forecast. `status` is `unavailable` when no currency has a balance to read \
                   spending by: the buckets are still listed, but what they say was spent and is \
                   left isn't known. It is `provisional` with any blocker or caution, and `firm` \
                   otherwise; `getForecast` describes the blockers and cautions.\n\n\
                   Needs `read`; a token with account grants also needs `all` at `transactions`, \
                   since the answer sums every account. The refusal is the same whatever exists.",
    security(("bearer" = [])),
    params(BucketsQuery),
    responses(
        (status = 200, description = "The month's buckets, even when what was spent isn't known: \
                                      see `status`.",
         body = Buckets),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<BucketsQuery>,
) -> Result<Json<Buckets>, Problem> {
    Ok(Json(state.ledger.buckets(&actor, query.month).await?))
}
