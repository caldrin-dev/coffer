//! `/api/v1/reports/spending-comparison`: spending against the same dates a year earlier.

use axum::Json;
use axum::extract::State;
use coffer_domain::ids::CategoryId;
use coffer_domain::spending_comparison::{ComparisonSpan, SpendingComparison};
use serde::Deserialize;
use utoipa::IntoParams;

use super::extract::TypedQuery;
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};

/// What to compare.
#[derive(Debug, Clone, Copy, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct SpendingComparisonQuery {
    /// This calendar month, quarter or year so far, or up to 10 `years`.
    #[param(inline)]
    span: ComparisonSpan,
    /// Only this category, with its largest purchases.
    #[param(value_type = Option<String>)]
    category: Option<CategoryId>,
}

/// Spending compared.
#[utoipa::path(
    get,
    path = "/api/v1/reports/spending-comparison",
    operation_id = "getSpendingComparison",
    tag = tags::REPORTS,
    description = "Spending so far this month, quarter or year against the same dates a year \
                   earlier, with what is big and not monthly kept apart. What counts, and how, \
                   is what `getSpending` counts: a period's `total` is its `spending.total` for \
                   the same dates. There is one entry per currency, never converted or added to \
                   another.\n\n\
                   `periods` says the dates, both included, the current one first, through the \
                   household's today. 29 February compares with the 28th. `years` goes back \
                   up to 10 calendar years, each to the same day of the year (`same_dates`) and \
                   then whole (`whole`), so a year is in it twice: never add the two. Every \
                   `figures` and `amounts` has one entry per period, in that order.\n\n\
                   `history_from` is the day of the household's first posted transaction. An \
                   earlier period that begins before it has `history_too_short` and `null` \
                   figures: there is nothing to compare with, which isn't 0. `years` ends with \
                   the first such year.\n\n\
                   Each account has a history of its own, often only a bank's last months when \
                   it was connected. `cautions` has an `account_history_starts_later` for each \
                   account money is spent from whose first posted transaction, `first_on`, is \
                   after an earlier period with figures begins. Every period whose `from` is \
                   before `first_on` leaves out what the account spent until then, so say it \
                   with the figures, which stay as they are: last year may only look cheaper. \
                   The account may also be new: coffer can't tell. With `category` it is named \
                   whether or not it ever spent in it.\n\n\
                   `everyday` and `set_apart` add up to `total`, except `count`. A category is \
                   set apart with `updateCategory`, for every period at once, past ones \
                   included. `everyday_lines` and `set_apart_lines` have a line for each \
                   category with something in any period. `uncategorized` counts the outflows \
                   with no category yet, never in `total`. The other figures are those of \
                   `getSpending`, as are the `cautions`, for any of the periods.\n\n\
                   With `category`, everything is narrowed to it, `uncategorized` is empty, and \
                   each period has `largest_purchases`: the 10 transactions that spent the most \
                   in it, by their splits there alone, less what was taken back in the same \
                   transaction. A refund by itself is in the total and isn't a purchase. An \
                   unknown category is 422, and so is a total too large to represent.\n\n\
                   Needs `read`; a token with account grants also needs `all` at `transactions`, \
                   since the answer sums every account. The refusal is the same whatever exists.",
    security(("bearer" = [])),
    params(SpendingComparisonQuery),
    responses(
        (status = 200, description = "The comparison.", body = SpendingComparison),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<SpendingComparisonQuery>,
) -> Result<Json<SpendingComparison>, Problem> {
    Ok(Json(
        state
            .ledger
            .spending_comparison(&actor, query.span, query.category)
            .await?,
    ))
}
