//! `/api/v1/reports`: what happened against what was planned, and net worth over time.

use axum::Json;
use axum::extract::State;
use coffer_domain::net_worth::{NetWorthChange, NetWorthReport};
use coffer_domain::plan_report::PlanReport;

use super::extract::TypedQuery;
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};
use crate::ledger::net_worth::{NetWorthChangeQuery, NetWorthQuery};
use crate::ledger::plan_report::PlanReportQuery;

/// Plan versus actual.
#[utoipa::path(
    get,
    path = "/api/v1/reports/plan-vs-actual",
    operation_id = "getPlanVsActual",
    tag = tags::REPORTS,
    description = "Per category and month, what the plan says against what happened. `planned` \
                   is the occurrences of today's active items falling in the month, not spread \
                   across months, at the amount, category, spending kind and schedule the item had \
                   that month. `actual` is posted splits on any of the \
                   household's accounts: positive for spending in an \
                   `expense` category and for income in an `income` one, net of refunds, so it \
                   can be negative. `transfer` categories don't count. `difference` is `planned` \
                   minus `actual`, and `rolling_average` the mean of `actual` over the \
                   `average_months` calendar months ending at that month, zeros included.\n\n\
                   Most money that isn't in `actual` is reported beside it, at what its splits say, \
                   not the transaction's revised amount. Not reported here: a deposit with no \
                   splits, which may be income (`getSpending` has it in `uncategorized_inflows`), \
                   what is in a `transfer` category, pending transactions, and money with no splits \
                   on invested or illiquid accounts or on accounts that aren't the household's \
                   (`listTransactions` has them). `not_the_households` is the net of categorized \
                   money on those last ones, whatever its flags. A charge, or a deposit in an \
                   `income` category, whose provider removed it or revised it away from its \
                   splits stays out of `actual`, with the amount in `left_out`; a refund on such \
                   a transaction keeps counting. A possible duplicate stays in `actual`, with the \
                   amount it adds there in `possible_duplicate` and the amount it takes off, \
                   such as a refund, in `possible_duplicate_lowering`: if those are copies, \
                   `actual` is too low by that much. A split linked to a goal counts only on that \
                   goal's line in `goals`, as `spent_against` beside what its schedule `accrued`, \
                   and a removed, revised or possibly duplicate charge there is in that line's \
                   `left_out`, while what flagged refunds take off `spent_against` is in its \
                   `possible_duplicate_lowering`. Outflows with no splits are never spending: `uncategorized` lists \
                   them, without invested and illiquid accounts. What a transfer link between two \
                   counted accounts says moved is out of all of these, whatever it is filed as: \
                   `moved_between_counted_accounts` says what left and what arrived, per month \
                   and currency, and a difference between the legs stays as filed. Any other link \
                   changes nothing here. An account closed since its leg posted still counts.\n\n\
                   An occurrence a person settled (`settlePlanItem`) stays in `planned`, since it \
                   is what was planned: a row's `settled` says how much of `planned` it is, and \
                   the list `settled` says which item, for which month, and whether `paid` or \
                   `skipped`. In `rollovers` one settled as `paid` takes the payment that fits it, \
                   or up to its amount of the spending, once over the reported months, and one \
                   settled as `skipped` takes nothing.\n\n\
                   `rollovers` has a line for each category and currency with a budget: what was \
                   `budgeted` over the reported months up to today's, what they `spent` on it while \
                   a budget was running, less what bills and one-offs take as in the forecast, \
                   and the `rollover` between them, positive for unspent and negative for \
                   overspent. A payment that may be the budget's own spending stays on the \
                   budget, up to the bill's amount. It is a window over those months, not a running balance, so \
                   moving `from` changes it, and today's month counts all its budget occurrences. \
                   A bill has none, and the forecast doesn't carry it over. `partial_months` names \
                   the reported month holding today, whose figures aren't final. Amounts are \
                   integer minor units, and currencies are never netted.\n\n\
                   Needs `read`; a token with account grants also needs `all` at `transactions`, \
                   since the answer sums every account. The refusal is the same whatever exists.",
    security(("bearer" = [])),
    params(PlanReportQuery),
    responses(
        (status = 200, description = "The report.", body = PlanReport),
        CommonProblems,
    ),
)]
pub(super) async fn plan_vs_actual(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<PlanReportQuery>,
) -> Result<Json<PlanReport>, Problem> {
    Ok(Json(state.ledger.plan_vs_actual(&actor, query).await?))
}

/// Net worth over time.
#[utoipa::path(
    get,
    path = "/api/v1/reports/net-worth",
    operation_id = "getNetWorth",
    tag = tags::REPORTS,
    description = "What the household is worth, period by period, in the display currency.\n\n\
                   A point is the value on the last day of its period, or on the last day \
                   available when it says `partial`: `on` is that day and `period_start` the first \
                   day of the period inside the range. A week ends on Sunday. Each account's \
                   latest balance on or before `on` counts, so a balance carries forward until a \
                   newer one. A period where nothing counts is left out, and at most 1,000 periods \
                   are answered: a longer range is 422, whatever is stored. `through` is the last \
                   day with values: no later day, and no day after today, is a point. It is \
                   `null` while the values are being rebuilt.\n\n\
                   `total` is the sum of the counted accounts' amounts, each converted and rounded \
                   on its own, so every breakdown adds up to it. It is `null`, never a partial sum, \
                   when one of them has no amount: `unconverted` names the accounts, and a caution \
                   says why. A `by_liquidity` line is `null` the same way. `by_currency` is the \
                   native sum per currency, with no rate involved, so nothing is omitted; only an \
                   account with no value that day can't be in it. An account that never had a \
                   balance is in neither `unconverted` nor a `null` total: every sum is without \
                   it, and `balance_missing` names it.\n\n\
                   In `accounts`, each account that is the household's says whether it counts, its \
                   `first_on` (a jump that \
                   day is an account arriving, not money) and its `closed_on` (a closed account \
                   stops counting that day unless it still owes). Its `points` say the `balance` in \
                   its own currency, `balance_on`, the date of the snapshot that balance comes \
                   from, `balance_source`, the `amount` in the display currency and `rate_on`, the \
                   older of the dates of the rates used: a weekend reports Friday's. `manual_rate` on \
                   a point, a `by_liquidity` line or an account's point says an amount there used \
                   a rate an admin entered, and `manual_rates` names the currency and the points: for \
                   information, since it doesn't stop a report being `firm`.\n\n\
                   `status` says how far to trust it. `firm` is numbers with nothing to warn about. \
                   `provisional` is numbers with `cautions`. `unavailable` is `blockers`: \
                   `display_currency_not_set` (an admin has to choose one, and points still hold \
                   `by_currency`), `rebuilding` (no points until the values are rebuilt) or \
                   `no_counted_accounts` (not a net worth of zero).\n\n\
                   The cautions: `rate_missing`, with a reason of `not_fetched_yet`, \
                   `not_published`, `fetch_failing`, `provider_off` or `none_that_early`; \
                   `rate_stale`, a rate more than a week older than its day, as for a discontinued \
                   currency; `amount_too_large`, a conversion that doesn't fit; `balance_stale`, \
                   an old balance on the latest point; `to_date_not_yet_filled`, later days not \
                   answered yet; `daily_value_missing`, an account with no value on a day after \
                   its first, which is a hole and not money leaving; \
                   `balance_missing`, an open account that counts and never had a balance; \
                   `nothing_counted_after_last_point`, so the last point isn't the value now; \
                   `liability_balance_positive`, perhaps a wrong sign, added as it stands; and \
                   `closed_account_owing`, a debt still counting.\n\n\
                   `buckets` holds the money that isn't the household's, in no number above: **nothing \
                   adds a bucket to `total`, or one bucket to another**, and nothing about one \
                   touches the household's `status`, `points`, `accounts`, `blockers` or `cautions`. \
                   There is one per `belongs_to` and exact `beneficiary`, so two spellings of a name \
                   are two buckets: `someone_else` before `given_away`, and within one no label \
                   (`beneficiary` is `null`) first, then labels by their bytes. Each is the same \
                   calculation over its own accounts, listed only there, all of them `counted` in \
                   that bucket, with its own `status`, `points`, `accounts`, `blockers` and \
                   `cautions`. There, `no_counted_accounts` means nothing in it has a value in this \
                   range. It answers from balances as they stand and whose money an account is now: \
                   moving an account moves its whole history. While `rebuilding`, `buckets` is \
                   empty.\n\n\
                   Needs `read`. **A token with account grants gets the sum of the accounts it can \
                   see at `balances`, and nothing marks it as partial**, since that would reveal \
                   that there are others. An agent holding such a token must not report the sum as \
                   the whole household's. A bucket is made from those same accounts and sums them, \
                   unmarked: holding one of a child's two accounts, it sees a bucket of one. Nothing \
                   in the answer depends on an account the token \
                   can't see, except that rates are stored once for the household: a currency the \
                   token sees has its rates as soon as anyone's use fetched them. A sum too large to \
                   represent, in the household's money or a bucket's the token sees, refuses the \
                   whole report with 422. Amounts are integer minor units. It writes nothing.",
    security(("bearer" = [])),
    params(NetWorthQuery),
    responses(
        (status = 200, description = "The report.", body = NetWorthReport),
        CommonProblems,
    ),
)]
pub(super) async fn net_worth(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<NetWorthQuery>,
) -> Result<Json<NetWorthReport>, Problem> {
    Ok(Json(state.ledger.net_worth(&actor, query).await?))
}

/// Why net worth moved.
#[utoipa::path(
    get,
    path = "/api/v1/reports/net-worth-change",
    operation_id = "getNetWorthChange",
    tag = tags::REPORTS,
    description = "Why net worth moved between the ends of two days, and what was paid into \
                   investments against what they earned. `opening` and `closing` are what \
                   `getNetWorth` answers for those days, and `change` is in the display currency: \
                   its parts add up to `total` exactly, and what isn't known is in \
                   `not_explained`, never in another part.\n\n\
                   `saved` is income less spending as filed, without what sits on investments, \
                   loans, homes and the like, less what loans were paid by a transfer link. It \
                   isn't the monthly saving of `getFuture`, which averages 12 whole months and can \
                   count loan payments as saved: here they are `paid_down`, how much less loans and \
                   mortgages owe. `paid_in_unlinked` is what transfers with no link brought into \
                   investments, less what they took out: nothing says where from, so none of it is \
                   in `saved`. Link such a transfer and it leaves this part; a contribution from \
                   pay stays, and is new money. `earned` is what \
                   investments changed by less what was paid in, as far as it is sure, an estimate. \
                   `revalued` is homes, vehicles and the like. `exchange_rates` is what rates did \
                   to the opening balances and, since the day it posted, to money moved between \
                   currencies, with the rounding: what an exchange lost on its own day isn't there. \
                   Every other part is converted at the last day's rate. `added_or_closed` is \
                   accounts arriving, which nobody earned, or closing. `on_its_way` left one account \
                   and reaches the other outside these days, or the reverse. `not_explained` is the \
                   rest, never spread over the others: `unexplained` lists it by account and \
                   `reason`. `by_currency` is the same with no rate, where `exchanged` is what came \
                   from or went to other currencies.\n\n\
                   Each account is compared between its latest balances by the two days, so a \
                   transaction counts from the balance that shows it: one dated after the last \
                   balance is in no part yet, and `balance_behind` says so. After an account closed \
                   nothing counts (`posted_after_closing`). Pending transactions and those a \
                   provider took back don't count. One that may be another listed again \
                   (`possible_duplicate`) is in no part until someone says.\n\n\
                   In `investments`, `paid_in` is the net of what crossed that account's own border: \
                   transactions linked to any other account, and those filed as a transfer with no \
                   link. In `total` a move between two investments cancels out. `earned` keeps \
                   dividends and fees inside the account. A transaction that isn't filed could be \
                   either, or shares bought with cash already there, so `earned` is then the amount \
                   nearest zero between `earned_from` and `earned_to`, the split is `provisional` and \
                   the rest is in `not_split`. `paid_in` is `null` for an account with no \
                   transactions by its last balance, whose change is then in `not_split` and \
                   `not_explained`.\n\n\
                   `status` is `unavailable` when `change` is `null`: `blockers`, or the `cautions` \
                   here, of `opening` or of `closing`, say why. It is `provisional` with anything \
                   `unexplained` or a caution. An account's flags, its class and whose money it is \
                   apply as they stand now to both days, and money that isn't the household's isn't \
                   here.\n\n\
                   Needs `read`. **A token with account grants gets the change of the accounts it \
                   sees at `balances`, and nothing marks it as partial.** Of one it doesn't see at \
                   `transactions`, only balances are read (`transactions_not_visible`), and a \
                   transfer link with a side it can't see is as if it weren't there. Amounts are \
                   integer minor units. It writes nothing.",
    security(("bearer" = [])),
    params(NetWorthChangeQuery),
    responses(
        (status = 200, description = "The change and its parts.", body = NetWorthChange),
        CommonProblems,
    ),
)]
pub(super) async fn net_worth_change(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<NetWorthChangeQuery>,
) -> Result<Json<NetWorthChange>, Problem> {
    Ok(Json(state.ledger.net_worth_change(&actor, query).await?))
}
