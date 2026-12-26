//! `/api/v1/coming`: each bill, income and one-off to come, by date.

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
use crate::ledger::coming::ComingView;

/// How far to look.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ComingQuery {
    /// The last day to cover, written exactly `YYYY-MM-DD`: from the household's today to the same
    /// day 12 months on. By default the day before the same day 3 months on, the last of
    /// `getCashProjection`.
    #[serde(default, deserialize_with = "strict_date::deserialize_option")]
    #[param(value_type = Option<String>, format = Date)]
    pub through: Option<Date>,
}

/// What is coming, by date.
#[utoipa::path(
    get,
    path = "/api/v1/coming",
    operation_id = "getComing",
    tag = tags::FORECAST,
    description = "Each bill, income and one-off that the plan has from `as_of`, the household's \
                   today, through `through`, by date, and what is late. They are the dates that \
                   `getForecast` counts: over the same days, an item's `still_due` add up to its \
                   line's `gross` for those to come and to its `unpaid` for the `late` ones. \
                   `through` includes that day for money both ways. A forecast's window may not: \
                   where the month that ends it is too short for today's day (one month from 31 \
                   January ends with February), it counts that last day's money out and not its \
                   income.\n\n\
                   A bill or one-off dated before today that nothing paid is listed at its own \
                   date, `late`, for as long as the forecast counts it: through the end of the \
                   month after its own. As in the forecast, one of last month dated before the \
                   household's first posted transaction isn't listed, nor any of last month's \
                   while there is none, since coffer can't say whether it was paid.\n\n\
                   A bill or one-off that is paid, matched up to 7 days early or settled \
                   (`settlePlanItem`) is left out, and so is income that already arrived. Paid \
                   here is what the forecast says: it goes by the payments it finds and by the \
                   months that were settled. It doesn't read the links, the answers and \
                   `paid_outside` of `listBills` yet, so a bill said to be paid there can still be \
                   listed here, and the two may differ, as with `getForecast`. Income \
                   due today is left out too, since a balance may already show it; income expected \
                   in an account that doesn't count as cash is listed, though the forecast adds it \
                   to nothing. What a cover moves this month changes no date's amount: the \
                   forecast's `covered` has it.\n\n\
                   `goals` are apart: those due by `through`, overdue ones included, that aren't \
                   completed and still need money. The forecast sets money aside for them month by \
                   month, so its line isn't `missing` before the due date. Budgets (`spending` \
                   `budget`) are in neither list, since they have no day: `getBuckets` has what \
                   this month's have left. So these dates aren't all that is going to be \
                   spent.\n\n\
                   There are no pages. An answer holds at most 10,000 dates, and a `through` that \
                   takes more is a 422, as is one before today or past 12 months: ask for an \
                   earlier day. A shorter answer holds the first dates of a longer one. Currencies \
                   are never added together or converted.\n\n\
                   Needs `read`; a token with account grants also needs `all` at `transactions`, \
                   as `getForecast` does. The refusal is the same whatever exists.",
    security(("bearer" = [])),
    params(ComingQuery),
    responses(
        (status = 200, description = "What is coming, by date.", body = ComingView),
        CommonProblems,
    ),
)]
pub(super) async fn get(
    State(state): State<AppState>,
    ApiActor(actor): ApiActor,
    TypedQuery(query): TypedQuery<ComingQuery>,
) -> Result<Json<ComingView>, Problem> {
    Ok(Json(state.ledger.coming(&actor, query.through).await?))
}
