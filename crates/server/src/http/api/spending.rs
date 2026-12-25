//! `/api/v1/reports/spending`: where the money went.

use axum::Json;
use axum::extract::State;
use coffer_domain::ids::{AccountId, CategoryGroupId, CategoryId};
use coffer_domain::spending::{SpendingBy, SpendingReport};
use coffer_store::SpendingFilter;
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::IntoParams;

use super::extract::TypedQuery;
use super::openapi::tags;
use super::transactions::Assignee;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};
use crate::ledger::spending::SpendingRequest;

/// Which spending a report covers.
#[derive(Debug, Clone, Copy, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct SpendingQuery {
    /// The first day, in the years 1970 to 2200.
    #[param(value_type = String, format = Date)]
    from: Date,
    /// The last day, included: at most 36 months after `from`.
    #[param(value_type = String, format = Date)]
    to: Date,
    /// What each line stands for, by default `category`.
    #[param(inline)]
    by: Option<SpendingBy>,
    /// `true` adds each line's months.
    monthly: Option<bool>,
    /// Only splits in this category.
    #[param(value_type = Option<String>)]
    category: Option<CategoryId>,
    /// Only splits in a category of this group.
    #[param(value_type = Option<String>)]
    group: Option<CategoryGroupId>,
    /// Only this account.
    #[param(value_type = Option<String>)]
    account: Option<AccountId>,
    /// Only transactions whose `person` is this member (an id), or that show none (`none`).
    #[param(value_type = Option<String>)]
    assignee: Option<Assignee>,
    /// The most lines per currency and list, by default 50.
    #[param(minimum = 1, maximum = 200)]
    limit: Option<u16>,
}

impl From<SpendingQuery> for SpendingRequest {
    fn from(query: SpendingQuery) -> Self {
        Self {
            from: query.from,
            to: query.to,
            by: query.by.unwrap_or_default(),
            monthly: query.monthly.unwrap_or(false),
            filter: SpendingFilter {
                account: query.account,
                assignee: query.assignee.map(|Assignee(filter)| filter),
                category: query.category,
                group: query.group,
            },
            limit: query.limit,
        }
    }
}

/// Spending.
#[utoipa::path(
    get,
    path = "/api/v1/reports/spending",
    operation_id = "getSpending",
    tag = tags::REPORTS,
    description = "Where the money went from `from` to `to`, both included, by category, group, \
                   payee or assignee, with income beside it. There is one entry per currency, \
                   never converted or added to another. `spending` is money in `expense` \
                   categories, positive for money spent and net of refunds, so a line can be \
                   negative; `income` is money in `income` categories. Each has a `total`, \
                   `lines` largest first and then by name, and `other`, which sums the lines \
                   past `limit`. `total` is `lines` plus `other`, except `count`: a transaction \
                   split over two lines is one in `total`. With `monthly`, each has `months`, \
                   those with something to say.\n\n\
                   What counts is what `getPlanVsActual` counts: posted splits on the \
                   household's accounts, without `transfer` categories and without money a \
                   transfer link says moved between counted accounts. One difference: **a split \
                   linked to a goal counts in its category here**, and `for_goals` says how much \
                   of `amount` that is. A charge, or a deposit in an `income` category, whose \
                   provider removed it or revised it away from its splits stays out of \
                   `amount`, with the figure in `left_out`. A possible duplicate stays in \
                   `amount`, with what it adds there in `possible_duplicate` and what it takes \
                   off, such as a refund, in `possible_duplicate_lowering`: if those are copies, \
                   `amount` is too low by that much.\n\n\
                   Beside the lines: `uncategorized` counts the outflows with no splits on the \
                   household's spendable accounts, which are never spending, and \
                   `uncategorized_inflows` the deposits with none there, which are never in \
                   `income` though they may be pay, so an `income` of 0 beside one doesn't mean \
                   nothing came in. Both count a transaction whose provider removed it and a \
                   possible duplicate, so a deposit may be in `income` and, as its unfiled \
                   copy, in `uncategorized_inflows`. `moved_between_counted_accounts` says what left and what \
                   arrived; `not_the_households` the net of categorized money on accounts that \
                   aren't the household's, whatever its flags.\n\n\
                   Reported nowhere here: what is in a `transfer` category, pending \
                   transactions, and money with no splits on invested or illiquid accounts or on \
                   accounts that aren't the household's: `listTransactions` has them. A split \
                   linked to a goal on an account that isn't the household's is on the goal's \
                   line of `getPlanVsActual`.\n\n\
                   `cautions` names a transfer link across currencies with a leg in the period \
                   whose legs disagree at the day's rate, as `getPlanVsActual` does. All of both \
                   legs counts as moved, so spending may be missing until a person checks the \
                   link.\n\n\
                   A `payee` line's payee is the one members see, compared ignoring case and \
                   surrounding space and shown as its latest spelling. A transaction without one \
                   goes by its description, and `from` says `description`. `key` is what a line \
                   stands for: a category, group or member id, or the payee's text in lower \
                   case; `null` with a `null` name for what shows nobody.\n\n\
                   An `assignee` line is a transaction's `person`: whom somebody chose, or the \
                   bank's name for the buyer was said to be, or a rule guessed, or the account's \
                   only holder. A name said to be no member's has its own line, with \
                   `not_a_member`; the filter `none` finds those too.\n\n\
                   The filters narrow every part but `cautions`. Narrowed to a category or \
                   group, `uncategorized` and `uncategorized_inflows` are empty, having no \
                   category, and \
                   `moved_between_counted_accounts` says what moved of the splits there. An \
                   unknown filter is 422. `partial_months` names the months the period only \
                   partly covers or that aren't over. Amounts are integer minor units, and a \
                   total too large to represent is 422.\n\n\
                   Needs `read`; a token with account grants also needs `all` at `transactions`, \
                   since the answer sums every account. The refusal is the same whatever exists.",
    security(("bearer" = [])),
    params(SpendingQuery),
    responses(
        (status = 200, description = "The report.", body = SpendingReport),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<SpendingQuery>,
) -> Result<Json<SpendingReport>, Problem> {
    Ok(Json(state.ledger.spending(&actor, query.into()).await?))
}
