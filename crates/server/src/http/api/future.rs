//! `/api/v1/future`: where net worth is heading, and the settings of that projection.

use axum::Json;
use axum::extract::State;
use coffer_domain::future::Future;

use super::extract::TypedJson;
use super::openapi::tags;
use crate::http::AppState;
use crate::http::extract::ApiActor;
use crate::http::problem::{CommonProblems, Problem};
use crate::ledger::future::FutureSettingsPatch;

/// Where net worth is heading.
#[utoipa::path(
    get,
    path = "/api/v1/future",
    operation_id = "getFuture",
    tag = tags::FUTURE,
    description = "Net worth 25 years ahead, as a range, and when it reaches the household's \
                   target. It isn't a prediction, a promise or advice: it says where today's \
                   net worth and today's saving lead if growth stays the same every year. Give \
                   the range with the likely value, never the likely value alone.\n\n\
                   Everything is in the display currency at today's exchange rates and in \
                   today's money: growth is real, over inflation. A line starts from \
                   `inputs.start` and, each month, grows by the exact twelfth root of the \
                   yearly growth, rounded to a minor unit, then takes in \
                   `inputs.monthly_saving`. `likely` uses `inputs.growth_bp` basis points a \
                   year, 500 (5%) unless the household set one. Each month, `pessimistic` is \
                   the lowest and `optimistic` the highest of the values at that growth and \
                   150 basis points (1.5 points) either side. Each line has today and the same \
                   day of each of the next 25 years. `target` says the first month each line \
                   is at or above the target: `likely`, `earliest` on `optimistic` and \
                   `latest` on `pessimistic`, `null` when that isn't within 25 years.\n\n\
                   The house is left out unless `include_house` is set: every account in the \
                   `illiquid` liquidity class, every `property` and every `mortgage`, with \
                   their net in `inputs.house_left_out`. A car goes with it, while its loan \
                   stays. \
                   `history` is net worth at each month's end so far, by the same rule.\n\n\
                   The monthly saving is what crosses the edge of the accounts the lines start \
                   from, averaged over the last 12 complete months. A transfer link between two \
                   of them only moved money, whatever it is filed as. One that leaves them is \
                   gone: `inputs.monthly_to_house`, such as mortgage payments while the house is \
                   left out, or `inputs.monthly_to_uncounted`, to other accounts net worth \
                   doesn't count. Money from another of the household's own accounts, such as a \
                   house sold or a loan drawn, is never income or a refund. What no link explains \
                   goes by its category: on cash and cards, `income` less `expense`, refunds \
                   lowering it, less outflows filed nowhere. Goals' spending and charges still \
                   pending count. Interest filed as an expense on a loan, and expenses paid from \
                   an investment account, are spending too, but nothing an investment or a loan \
                   takes in is income: growth covers what investments earn. Money that leaves an \
                   investment account filed nowhere is taken as a trade, with no caution. \
                   Deposits filed nowhere aren't income. Only months wholly after the first transaction count \
                   (`inputs.saving_months`). A saving the household set replaces the average, and \
                   `inputs.saving_source` says which was used.\n\n\
                   `status` is `unavailable` with a blocker, and then there are no lines; \
                   `provisional` with any caution; `firm` otherwise. Go by each `kind`. \
                   Blockers: `no_display_currency`, and `no_net_worth_today` when an account \
                   has no amount today, none counts or the day isn't filled yet. Cautions: \
                   `net_worth_provisional` (`getNetWorth` says why, naming with \
                   `balance_missing` an account that never had a balance); \
                   `house_owes_more_than_its_worth`, a debt the lines don't show; and, only \
                   when the saving comes from the data, what may make it too high, with a \
                   `monthly` amount: `loan_payments_counted_as_saved`, whole payments, whose \
                   interest wasn't saved; `moved_to_closed_accounts`, what went into accounts \
                   closed since and never left them, which net worth no longer counts; \
                   `unlinked_transfers`, gone to nobody knows where; \
                   `linked_transfers_differ`, legs of one currency that aren't equal; \
                   `spending_left_out`, charges their provider removed or revised; and \
                   `possible_duplicate_inflows`, income and refunds. Also then \
                   `account_started_late`, a cash or card account whose transactions cover only \
                   some of the months; `months_without_transactions`, those with nothing on any \
                   cash or card account, so one account's silent months aren't said; \
                   `transfer_link_rate_mismatch`, a link across currencies whose legs disagree \
                   by more than 5%, and no caution says it below that; \
                   and `transfer_link_rate_unchecked`, one no rate can check; \
                   `saving_rate_stale`; `saving_from_fewer_months`; and `no_saving_history`, \
                   which takes the saving as zero. Whatever the saving, \
                   `saving_currency_not_converted`, money left out for want of a rate; \
                   and `target_in_other_currency` and `saving_in_other_currency`, a setting \
                   ignored since the display currency changed.\n\n\
                   Tax, inflation beyond real growth, and good and bad years aren't modelled. \
                   A projection too large to represent is 422.\n\n\
                   Needs `read`; a token with account grants also needs `all` at \
                   `transactions`, since the answer sums every account. The refusal is the \
                   same whatever exists.",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The projection, even when it has no lines: see `status`.",
         body = Future),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
) -> Result<Json<Future>, Problem> {
    Ok(Json(state.ledger.future(&actor).await?))
}

/// Changes what the projection is made with.
#[utoipa::path(
    patch,
    path = "/api/v1/future/settings",
    operation_id = "updateFutureSettings",
    tag = tags::FUTURE,
    description = "Changes the settings given and answers the projection they make, as \
                   `getFuture` does. A field left out stays, so leave one out to keep it; \
                   `null` clears the target, or returns the growth, the monthly saving or \
                   `include_house` (to `false`) to its default. The defaults are \
                   no target, a growth of 500 basis points (5% a year over inflation), the \
                   monthly saving of the last 12 months' transactions, and the house left \
                   out. Set the monthly saving when that year was unusual, such as one with a \
                   large purchase.\n\n\
                   An amount must be in the display currency, and is refused with 422 without \
                   one. So is a target outside 1 to 10^15 minor units, a growth outside -500 \
                   to 1500, a monthly saving past 10^15 either way, and settings whose \
                   projection is too large to represent: nothing is saved then. Audited as \
                   `household.future.update` with the old and new values; the same settings \
                   again write nothing.\n\n\
                   Needs `write`, and from a token limited to areas the `plan` area; a token \
                   with account grants also needs `all` at `write`, as for a planned item. The \
                   refusal is the same whatever exists.",
    security(("bearer" = [])),
    request_body = FutureSettingsPatch,
    responses(
        (status = 200, description = "The projection with the settings as they now are.",
         body = Future),
        CommonProblems,
    ),
)]
pub(super) async fn update_settings(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedJson(patch): TypedJson<FutureSettingsPatch>,
) -> Result<Json<Future>, Problem> {
    Ok(Json(
        state.ledger.update_future_settings(&actor, patch).await?,
    ))
}
