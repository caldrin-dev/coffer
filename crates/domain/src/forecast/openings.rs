//! What each budget carried into a month (bill matching design §12): what the months before left to
//! one that repeats less often than monthly. Every other budget starts its month whole.

use super::buckets::long_budgets_used;
use super::covers::CoverMoves;
use super::{BucketsInput, ForecastError, ForecastInput, LineSource, long_budgets, money};
use crate::ids::PlannedItemId;
use crate::money::Money;
use crate::plan::CalendarMonth;

/// What a budget still had when `month` began, at the plan of that month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetOpening {
    pub item: PlannedItemId,
    pub month: CalendarMonth,
    /// Its amount less what the earlier months of its period spent, after the covers made in them.
    /// Below 0 when it was over, and above the amount when more was refunded than spent.
    pub left: Money,
}

/// The openings of the budgets in `input.month` whose period began in an earlier one: what each
/// has left in that month, before anything the month itself spent or covered.
///
/// # Errors
/// [`ForecastError::IncompleteInput`] when `input.months` misses a month since a period of
/// [`long_budgets`] starts; [`ForecastError::OutOfRange`] when a day or an amount is.
pub fn budget_openings(input: &BucketsInput) -> Result<Vec<BudgetOpening>, ForecastError> {
    let BucketsInput {
        forecast, month, ..
    } = input;
    let mut long = long_budgets(&forecast.items, *month)?;
    // All of them share what the earlier months spent, as they do in the month's own buckets.
    if long.iter().all(|one| one.period.from >= month.first_day()) {
        return Ok(Vec::new());
    }
    let day_before = month.first_day().yesterday();
    let day_before = day_before.map_err(|_| ForecastError::OutOfRange)?;
    let month_before = CalendarMonth::of(day_before).map_err(|_| ForecastError::OutOfRange)?;
    let used = long_budgets_used(&long, month_before, input.months.as_ref())?;
    let covers = forecast.covers.iter().filter(|cover| cover.month < *month);
    let before = ForecastInput {
        covers: covers.copied().collect(),
        ..forecast.clone()
    };
    let moves = CoverMoves::read(&before, *month)?.moves;

    long.retain(|one| one.period.from < month.first_day());
    let openings = long.iter().map(|one| {
        let source = LineSource::PlannedItem { id: one.item };
        let mut items = forecast.items.iter().zip(&moves);
        let found = items
            .find(|(item, _)| item.source == source && item.in_force.contains_month(*month))
            .ok_or(ForecastError::IncompleteInput)?;
        let planned = i128::from(one.amount.minor_units) + found.1.into - found.1.out_of;
        let left = planned - used.get(&one.item).copied().unwrap_or_default();
        Ok(BudgetOpening {
            item: one.item,
            month: *month,
            left: money(left, one.amount.currency)?,
        })
    });
    openings.collect()
}
