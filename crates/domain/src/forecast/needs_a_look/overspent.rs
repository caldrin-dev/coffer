//! How far this month took each bucket over, and which part of it the list still speaks of.
//!
//! A budget that repeats less often than monthly stays over until its period ends. What it was
//! over by when last month ended came out of that month's money, so only what this month added is
//! an overspend of this month.

use std::collections::BTreeMap;

use super::NeedsALookInput;
use crate::forecast::buckets::long_budgets_spent;
use crate::forecast::covers::{CoverMoves, Figures, Moves};
use crate::forecast::reduction::Reduction;
use crate::forecast::{
    Bucket, BucketKind, ForecastError, ForecastInput, LineSource, MonthsRecord, long_budgets,
};
use crate::ids::PlannedItemId;
use crate::money::Money;
use crate::plan::CalendarMonth;

/// What this month took one bucket over by, in minor units.
pub(super) struct Overspent<'a> {
    pub(super) bucket: &'a Bucket,
    /// What no cover took: what the list speaks of, when there is any.
    pub(super) uncovered: i128,
    /// What covers from the emergency fund took. It moved no money, so what paid for the overspend
    /// still paid for this part.
    pub(super) by_fund: i128,
    /// What it would be over by with no cover of this month, given or lent. None changes it, so
    /// neither does one change the order free money goes in.
    pub(super) before_covers: i128,
    /// How much of it a bucket or a goal can take off: less than all for a bill that lent money it
    /// has yet to pay or saved, which gets that back first.
    pub(super) coverable: i128,
}

/// A budget that repeats less often than monthly as last month left it.
struct LastMonth {
    planned: i128,
    /// What the covers made before this month did to it.
    moves: Moves,
    over: i128,
    by_fund: i128,
}

fn wide(money: Money) -> i128 {
    money.minor_units.into()
}

/// Every bucket that is over, in the order of the buckets, those covered whole too.
///
/// # Errors
/// [`ForecastError::IncompleteInput`] when `input.months` misses a month since a period of
/// [`long_budgets`] starts; [`ForecastError::OutOfRange`] for a day past the calendar's end.
pub(super) fn overspent<'a>(
    input: &NeedsALookInput<'a>,
    reduction: &Reduction,
) -> Result<Vec<Overspent<'a>>, ForecastError> {
    let (forecast, month) = (input.forecast, input.buckets.month);
    let last_month = as_last_month_left(forecast, month, input.months)?;
    let mut payments: BTreeMap<PlannedItemId, (i128, i128)> = BTreeMap::new();
    for (item, adjustment) in forecast.items.iter().zip(&reduction.by_item) {
        if let LineSource::PlannedItem { id } = item.source
            && item.in_force.contains_month(month)
        {
            let figures = Figures::of_payments(item, adjustment, month);
            payments.insert(id, (figures.over, figures.coverable(&adjustment.moves)));
        }
    }
    let buckets = input.buckets.buckets.iter();
    let over = buckets.filter(|bucket| bucket.over.minor_units > 0);
    Ok(over
        .map(|bucket| {
            let (over, uncovered) = (wide(bucket.over), wide(bucket.uncovered));
            if let Some(last) = last_month.get(&bucket.item) {
                let figures = Figures::of_budget(last.planned, wide(bucket.spent));
                let added = (over - last.over).max(0);
                let uncovered = (uncovered - (last.over - last.by_fund)).max(0);
                return Overspent {
                    bucket,
                    uncovered,
                    by_fund: (added - uncovered).max(0),
                    before_covers: figures.after(&last.moves).over - last.over,
                    coverable: uncovered,
                };
            }
            // A budget that is over has nothing left, so all it is given comes off that.
            let (before_covers, coverable) = if bucket.kind == BucketKind::Budget {
                let moved = wide(bucket.covered_in) - wide(bucket.covered_out);
                let before = (wide(bucket.spent) - (wide(bucket.planned) - moved)).max(0);
                (before, uncovered)
            } else {
                payments.get(&bucket.item).copied().unwrap_or_default()
            };
            Overspent {
                bucket,
                uncovered,
                by_fund: over - uncovered,
                before_covers,
                coverable,
            }
        })
        .collect())
}

/// Each budget that repeats less often than monthly, as the month before `month` left it: what its
/// period had spent and what the covers made by then had moved.
fn as_last_month_left(
    forecast: &ForecastInput,
    month: CalendarMonth,
    months: Option<&MonthsRecord>,
) -> Result<BTreeMap<PlannedItemId, LastMonth>, ForecastError> {
    let long = long_budgets(&forecast.items, month)?;
    if long.is_empty() {
        return Ok(BTreeMap::new());
    }
    let last_day = month.first_day().yesterday();
    let last_month = last_day
        .ok()
        .and_then(|day| CalendarMonth::of(day).ok())
        .ok_or(ForecastError::OutOfRange)?;
    let spent = long_budgets_spent(&long, last_month, months)?;
    let earlier = forecast.covers.iter().filter(|cover| cover.month < month);
    let before = ForecastInput {
        covers: earlier.copied().collect(),
        ..forecast.clone()
    };
    let moves = CoverMoves::read(&before, month)?.moves;
    let mut found = BTreeMap::new();
    for (item, moves) in forecast.items.iter().zip(moves) {
        let LineSource::PlannedItem { id } = item.source else {
            continue;
        };
        if !item.in_force.contains_month(month) || long.iter().all(|one| one.item != id) {
            continue;
        }
        let planned = i128::from(item.amount.minor_units);
        let spent = spent.get(&id).copied().unwrap_or_default();
        let over = Figures::of_budget(planned, spent).after(&moves).over;
        let last = LastMonth {
            planned,
            over,
            by_fund: moves.from_fund.min(over),
            moves,
        };
        found.insert(id, last);
    }
    Ok(found)
}
