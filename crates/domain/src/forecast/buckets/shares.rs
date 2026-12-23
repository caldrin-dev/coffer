//! Which budget of a category each purchase counts on, so that none counts on two.
//!
//! A month's spending, less what its bills take, first fills the month's budgets that repeat
//! monthly or more often, in date order. Only what is past them counts for a budget that repeats
//! less often, over the months of its period. Several of those sharing a category fill in date
//! order too. What is past every budget is on the last one.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::period::{LongBudget, is_long_budget, long_budgets};
use super::types::PeriodSpent;
use crate::forecast::claims::Claims;
use crate::forecast::reduction::{
    Occurrence, PoolKey, is_stored_budget, occurrences, pool_key, spend_on_budgets,
};
use crate::forecast::{ForecastError, ForecastInput, ItemInput};
use crate::ids::PlannedItemId;
use crate::plan::CalendarMonth;

/// A long budget's period: its item and the period's first day.
type PeriodId = (PlannedItemId, Date);

/// What each budget of `items` repeating monthly or more often spent of `month`'s `pools`, by
/// position. What is past them all is on the last, unless a budget in `long` has it.
pub(super) fn monthly_shares(
    items: &[ItemInput],
    month: CalendarMonth,
    mut pools: BTreeMap<PoolKey, i128>,
    long: &[LongBudget],
) -> BTreeMap<usize, i128> {
    let budgets = monthly_budgets(items, month);
    let last_of: BTreeMap<PoolKey, usize> = budgets
        .iter()
        .map(|budget| budget.key)
        .collect::<BTreeSet<PoolKey>>()
        .into_iter()
        .filter(|&key| long.iter().all(|one| key_of(one) != key))
        .filter_map(|key| {
            let of_key = budgets.iter().filter(|budget| budget.key == key);
            Some((key, of_key.max_by_key(|budget| budget.on)?.index))
        })
        .collect();
    let mut spent = spend_on_budgets(budgets, &mut pools);
    for (key, index) in last_of {
        let past = pools.get(&key).copied().unwrap_or_default().max(0);
        *spent.entry(index).or_default() += past;
    }
    spent
}

/// What each budget that [`long_budgets`] lists for `items` and `month` spent over its period, up
/// to the last day of `months` read: every calendar month from the first day any of those periods
/// starts through `month`, oldest first, one input each as
/// [`taken_by_bills`](crate::forecast::taken_by_bills) reads them. Each holds the plan in force
/// that month, since a purchase fills the budgets of its own month. `months` is not read when no
/// budget is listed.
///
/// # Errors
/// [`ForecastError::IncompleteInput`] when a month is missing, out of order or, before `month`,
/// not read on its last day; [`ForecastError::OutOfRange`] when a total doesn't fit in `i64`.
pub fn long_budgets_spent(
    items: &[ItemInput],
    month: CalendarMonth,
    months: impl IntoIterator<Item = ForecastInput>,
) -> Result<Vec<PeriodSpent>, ForecastError> {
    let asked = long_budgets(items, month)?;
    let Some(first_day) = asked.iter().map(|one| one.period.from).min() else {
        return Ok(Vec::new());
    };
    let mut in_month = CalendarMonth::of(first_day).map_err(|_| ForecastError::OutOfRange)?;
    let mut claims = Claims::default();
    let mut spent: BTreeMap<PeriodId, i128> = BTreeMap::new();
    for input in months {
        let whole = input.as_of == input.as_of.last_of_month();
        if CalendarMonth::of(input.as_of) != Ok(in_month) || (in_month < month && !whole) {
            return Err(ForecastError::IncompleteInput);
        }
        let started: Vec<LongBudget> = asked
            .iter()
            .filter(|one| one.period.from <= in_month.first_day())
            .copied()
            .collect();
        let keys: BTreeSet<PoolKey> = started.iter().map(key_of).collect();
        let mut pools = claims
            .left_in(&input, in_month, |key| keys.contains(&key))?
            .on_budgets;
        spend_on_budgets(monthly_budgets(&input.items, in_month), &mut pools);

        // A period that ended before `month` had its share of the months it held.
        let mut sharing = started;
        sharing.extend(
            long_budgets(&input.items, in_month)?
                .into_iter()
                .filter(|one| asked.iter().all(|other| period_id(other) != period_id(one))),
        );
        sharing.sort_by_key(|one| one.dated);
        for key in keys {
            let of_key: Vec<&LongBudget> =
                sharing.iter().filter(|one| key_of(one) == key).collect();
            share(
                pools.get(&key).copied().unwrap_or_default(),
                &of_key,
                &mut spent,
            );
        }
        in_month = in_month.next();
    }
    if in_month != month.next() {
        return Err(ForecastError::IncompleteInput);
    }
    asked
        .iter()
        .map(|one| {
            let minor = spent.get(&period_id(one)).copied().unwrap_or_default();
            Ok(PeriodSpent {
                item: one.item,
                spent_minor: i64::try_from(minor.max(0)).map_err(|_| ForecastError::OutOfRange)?,
            })
        })
        .collect()
}

fn key_of(one: &LongBudget) -> PoolKey {
    (one.category, one.amount.currency)
}

fn period_id(one: &LongBudget) -> PeriodId {
    (one.item, one.period.from)
}

/// The occurrences in `month` of the budgets that repeat monthly or more often.
fn monthly_budgets(items: &[ItemInput], month: CalendarMonth) -> Vec<Occurrence> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| is_stored_budget(item) && !is_long_budget(item))
        .filter_map(|(index, item)| Some((index, item, pool_key(item)?)))
        .flat_map(|(index, item, key)| {
            let amount = i128::from(item.amount.minor_units);
            occurrences(item.occurrences_in(month), index, key, amount)
        })
        .collect()
}

/// Adds `left`, what one month spent past its monthly budgets, to what the periods in `sharing`,
/// in date order, spent. A refund undoes what the last of them spent first. One that is more than
/// they spent leaves the last below 0, which what is spent next makes up for.
fn share(mut left: i128, sharing: &[&LongBudget], spent: &mut BTreeMap<PeriodId, i128>) {
    if left < 0 {
        for one in sharing.iter().rev() {
            let used = spent.entry(period_id(one)).or_default();
            let undone = (-left).min((*used).max(0));
            *used -= undone;
            left += undone;
        }
    } else {
        for one in sharing {
            let used = spent.entry(period_id(one)).or_default();
            let made_up = left.min((-*used).max(0));
            *used += made_up;
            left -= made_up;
        }
        for one in sharing {
            let used = spent.entry(period_id(one)).or_default();
            let filled = left.min((i128::from(one.amount.minor_units) - *used).max(0));
            *used += filled;
            left -= filled;
        }
    }
    if let Some(last) = sharing.last() {
        *spent.entry(period_id(last)).or_default() += left;
    }
}
