//! The period of a budget that repeats less often than monthly (money redesign §10.10).
//!
//! It runs in whole calendar months, from the month of its latest occurrence to the month of the
//! next one, since a budget counts its whole month whatever day it is dated (spec §8.9 R9): the
//! forecast lowers it by what was spent from the 1st, and this must agree.

use std::collections::BTreeSet;

use jiff::Span;
use jiff::civil::Date;
use serde::Serialize;

use crate::forecast::reduction::is_stored_budget;
use crate::forecast::{ForecastError, ItemInput, LineSource, MonthsRecord, SpentTransaction};
use crate::ids::{CategoryId, PlannedItemId, TransactionId};
use crate::money::Money;
use crate::plan::{CalendarMonth, IntervalUnit, PlanSchedule};

const SHORTEST_MONTH_DAYS: u16 = 28;

/// Whole calendar months.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct BucketPeriod {
    /// The first day of the first month.
    pub from: Date,
    /// The first day of the month after the last.
    pub until_exclusive: Date,
}

/// A budget that repeats less often than monthly, at the values in force in one month of its
/// period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongBudget {
    pub item: PlannedItemId,
    pub category: CategoryId,
    pub amount: Money,
    /// The occurrence the period starts from: budgets sharing a category are used up in this
    /// order.
    pub dated: Date,
    pub period: BucketPeriod,
}

/// The stored budgets of `items` that repeat less often than monthly and whose period holds
/// `month`. What they spent is read from the record of every month since the first of their periods
/// starts, [`BucketsInput::months`](super::BucketsInput::months).
///
/// # Errors
/// [`ForecastError::OutOfRange`] when a period runs past the calendar's end.
pub fn long_budgets(
    items: &[ItemInput],
    month: CalendarMonth,
) -> Result<Vec<LongBudget>, ForecastError> {
    let mut found = Vec::new();
    for item in items
        .iter()
        .filter(|item| item.in_force.contains_month(month) && is_long_budget(item))
    {
        if let (LineSource::PlannedItem { id }, Some(category), Some((dated, period))) =
            (item.source, item.category, period_of(item, month)?)
        {
            found.push(LongBudget {
                item: id,
                category,
                amount: item.amount,
                dated,
                period,
            });
        }
    }
    Ok(found)
}

/// How many transactions that may be another one again `record` holds in the categories of `long`,
/// each from the start of its budget's period through `month`, without those `counted` already.
/// Another month's forecast says nothing of them, and the budget has the money twice until someone
/// answers. `record` may hold later days, which `month`'s buckets don't count.
pub(super) fn possible_duplicates(
    long: &[LongBudget],
    month: CalendarMonth,
    record: Option<&MonthsRecord>,
    counted: impl Fn(&SpentTransaction) -> bool,
) -> u32 {
    let last_day = month.first_day().last_of_month();
    let on_a_budget = |row: &SpentTransaction| {
        long.iter().any(|one| {
            (one.category, one.amount.currency) == (row.category, row.currency)
                && (one.period.from..=last_day).contains(&row.posted_on)
        })
    };
    let rows = record.into_iter().flat_map(|record| &record.rows);
    let doubtful: BTreeSet<TransactionId> = rows
        .filter(|row| row.possible_duplicate && on_a_budget(row) && !counted(row))
        .map(|row| row.transaction)
        .collect();
    u32::try_from(doubtful.len()).unwrap_or(u32::MAX)
}

/// Whether `item` is a stored budget whose occurrences are always further apart than a month.
pub(in crate::forecast) fn is_long_budget(item: &ItemInput) -> bool {
    item.schedule.repeats_less_than_monthly() && is_stored_budget(item)
}

/// Whether `item` is a stored budget of 29 to 31 days whose occurrences pass over `month` while it
/// runs, as one of 31 January and 3 March passes over February. It plans nothing in it, and what
/// is spent there is still its category's.
pub(in crate::forecast) fn skips_a_month(item: &ItemInput, month: CalendarMonth) -> bool {
    is_stored_budget(item)
        && !is_long_budget(item)
        && item.in_force.contains_month(month)
        && item.schedule.runs_in(month)
        && matches!(item.schedule, PlanSchedule::Recurring { every, unit: IntervalUnit::Days, end_on, .. }
            if every >= SHORTEST_MONTH_DAYS
                && end_on.is_none_or(|end| end >= month.first_day().last_of_month()))
        && item.occurrences_in(month).is_empty()
}

/// The period of `item`, a budget [`is_long_budget`] is true of, that holds `month`, and the
/// occurrence it starts from. `None` before its first occurrence and once it has ended. That
/// occurrence may be older than the values in force in `month`, so it is read whatever months they
/// are in force for. After a change of schedule the period under way runs until the new one's first
/// date, and a budget that was monthly or more often until then has none before that date.
fn period_of(
    item: &ItemInput,
    month: CalendarMonth,
) -> Result<Option<(Date, BucketPeriod)>, ForecastError> {
    let PlanSchedule::Recurring {
        every,
        unit,
        end_on,
        ..
    } = item.schedule
    else {
        return Ok(None);
    };
    if end_on.is_some_and(|end| end < month.first_day()) {
        return Ok(None);
    }
    let every = i64::from(every);
    let step = match unit {
        IntervalUnit::Days => Span::new().try_days(every),
        IntervalUnit::Weeks => Span::new().try_weeks(every),
        IntervalUnit::Months => Span::new().try_months(every),
        IntervalUnit::Years => Span::new().try_years(every),
    }
    .map_err(|_| ForecastError::OutOfRange)?;
    let next_month = month
        .first_day()
        .checked_add(Span::new().months(1))
        .map_err(|_| ForecastError::OutOfRange)?;
    // One step back holds the latest occurrence, wherever in its month it is clamped to.
    let one_step_back = next_month.checked_sub(step).unwrap_or(Date::MIN);
    let since = item.earlier.map(|earlier| earlier.until.first_day());
    let latest = item
        .schedule
        .occurrences(
            since.map_or(one_step_back, |day| day.max(one_step_back)),
            next_month,
        )
        .last()
        .copied();
    let (started, next) = match (latest, item.earlier) {
        (Some(latest), _) => (
            latest,
            latest
                .checked_add(step)
                .map_err(|_| ForecastError::OutOfRange)?,
        ),
        (None, Some(earlier)) => {
            let Some(last_on) = earlier.last_on.filter(|_| earlier.less_than_monthly) else {
                return Ok(None);
            };
            (last_on, first_from(&item.schedule, next_month, step)?)
        }
        (None, None) => return Ok(None),
    };
    Ok(Some((
        started,
        BucketPeriod {
            from: started.first_of_month(),
            until_exclusive: next.first_of_month(),
        },
    )))
}

/// The first date from `from` on of `schedule`, whose dates are a `step` apart, wherever it ends:
/// an end stops the periods after it and shortens none.
fn first_from(schedule: &PlanSchedule, from: Date, step: Span) -> Result<Date, ForecastError> {
    let mut endless = *schedule;
    let PlanSchedule::Recurring {
        anchor_on, end_on, ..
    } = &mut endless
    else {
        return Err(ForecastError::OutOfRange);
    };
    *end_on = None;
    let anchor_on = *anchor_on;
    if anchor_on >= from {
        return Ok(anchor_on);
    }
    // One step on holds the next, and the day after it one that a short month clamped.
    let until = from
        .checked_add(step)
        .and_then(|day| day.checked_add(Span::new().months(1)))
        .map_err(|_| ForecastError::OutOfRange)?;
    let found = endless.occurrences(from, until).first().copied();
    found.ok_or(ForecastError::OutOfRange)
}
