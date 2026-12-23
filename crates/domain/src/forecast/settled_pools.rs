//! How much of a category's spending is its budgets' when a bill in it was settled (spec §8.9
//! R9a). One settled as paid was paid with something, which may be in the category's spending, so
//! it keeps that off the budgets, but never so far that settling raises what the category still
//! needs, [covers](super::covers) counted.
//!
//! Covers matter to that because they move the plan. A bill that lent its money saves nothing when
//! it is settled, so it may not take any spending off the budget it lent to either.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::bill_matching::{Bill, Matching, Seen, match_bills};
use super::covers::{CoverMoves, Figures};
use super::reduction::{
    MonthSpent, Occurrence, PoolKey, bills_and_budgets, is_stored_budget, pool_key,
    spend_on_budgets,
};
use super::settled::settlement_of;
use super::{ForecastError, ForecastInput};
use crate::plan::CalendarMonth;

/// The pools `matching` leaves, and none lower than settling can have made it: what a category
/// needs with its bills settled is no more than with none settled. That holds however a settled
/// bill sends a payment on: to one not yet due, which then needs nothing, or to a smaller one in
/// tolerance.
///
/// Also the pools where that assumption moved the pool: a charge no transaction fits, or the
/// floor, so a budget's reduction there may be money that was the bill's.
pub(super) fn pools_settled(
    month: &MonthSpent<'_>,
    bills: &[Bill],
    matching: &Matching,
    month_budgets: &[Occurrence],
    covers: &CoverMoves,
    (reducible_until, end_exclusive): (Date, Date),
) -> Result<(BTreeMap<PoolKey, i128>, BTreeSet<PoolKey>), ForecastError> {
    let mut pools = month.after(bills, matching);
    if bills.iter().all(|bill| bill.settled.is_none()) {
        return Ok((pools, BTreeSet::new()));
    }
    let mut assumed: BTreeSet<PoolKey> = matching
        .settled_charges
        .iter()
        .filter(|&(_, &charged)| charged > 0)
        .filter_map(|(&position, _)| Some(bills.get(position)?.key))
        .collect();
    // Read again rather than cleared in `bills`, which leaves out what was skipped ahead of its
    // date: with nothing settled a payment may pay it.
    let mut clear = month.input.clone();
    for item in &mut clear.items {
        item.settled.clear();
    }
    let (plain, _) = bills_and_budgets(&clear, reducible_until, end_exclusive);
    let unsettled = match_bills(&plain, &clear);
    let pools_unsettled = month.after(&plain, &unsettled);
    let needs = Needs {
        input: month.input,
        month_budgets,
        covers,
    };
    let bills_before = needs.of_bills(&clear, &plain, &unsettled.seen);
    let bills_now = needs.of_bills(month.input, bills, &matching.seen);
    for (key, pool) in &mut pools {
        let of_key = |amounts: &BTreeMap<PoolKey, i128>| amounts.get(key).copied().unwrap_or(0);
        let before = needs.of_budgets(*key, of_key(&pools_unsettled))? + of_key(&bills_before);
        let floored = needs.least_pool(*key, *pool, before - of_key(&bills_now))?;
        if floored > *pool {
            assumed.insert(*key);
        }
        *pool = floored;
    }
    Ok((pools, assumed))
}

/// What a category still needs, once covers have moved its plan.
struct Needs<'a> {
    input: &'a ForecastInput,
    month_budgets: &'a [Occurrence],
    covers: &'a CoverMoves,
}

impl Needs<'_> {
    /// What `seen` leaves `bills`, those of `input`, needing per category and currency: an
    /// occurrence counts in full unless it was paid, whatever its date. Nothing that is settled or
    /// dated before the history counts. Those of the month are read with what covers gave their
    /// item or took.
    fn of_bills(
        &self,
        input: &ForecastInput,
        bills: &[Bill],
        seen: &[Seen],
    ) -> BTreeMap<PoolKey, i128> {
        let month = self.covers.month;
        let mut needed: BTreeMap<PoolKey, i128> = BTreeMap::new();
        let mut paid: BTreeMap<(usize, Date), i128> = BTreeMap::new();
        for (bill, seen) in bills.iter().zip(seen) {
            let of_month = CalendarMonth::of(bill.on) == Ok(month);
            if let Seen::Paid(_, amount) = *seen {
                paid.insert((bill.index, bill.on), amount);
            } else if bill.settled.is_none() && !bill.before_history && !of_month {
                *needed.entry(bill.key).or_default() += bill.amount;
            }
        }
        for (index, item) in input.items.iter().enumerate() {
            let Some(key) = pool_key(item).filter(|_| !is_stored_budget(item)) else {
                continue;
            };
            let occurrences = item
                .occurrences_in(month)
                .into_iter()
                .map(|on| (settlement_of(item, on), paid.get(&(index, on)).copied()));
            let figures = Figures::of_occurrences(item.amount.minor_units.into(), occurrences);
            *needed.entry(key).or_default() += self.covers.after(index, figures).left;
        }
        needed
    }

    /// What the budgets of `key` need when `pool` is what they spent.
    fn of_budgets(&self, key: PoolKey, pool: i128) -> Result<i128, ForecastError> {
        let of_key = self.month_budgets.iter().filter(|budget| budget.key == key);
        let mut past_budgets = BTreeMap::from([(key, pool)]);
        let taken = spend_on_budgets(of_key.copied().collect(), &mut past_budgets);
        let mut needed = 0;
        for (index, item) in self.input.items.iter().enumerate() {
            if is_stored_budget(item) && pool_key(item) == Some(key) {
                let taken = taken.get(&index).copied().unwrap_or_default();
                let figures = self
                    .covers
                    .budget_figures(index, item, taken, &past_budgets)?;
                needed += figures.map_or(0, |plain| self.covers.after(index, plain).left);
            }
        }
        Ok(needed)
    }

    /// The least pool, `pool` or more, that leaves the budgets of `key` needing `at_most`, or as
    /// little as any pool can. What they need never rises with the pool.
    fn least_pool(&self, key: PoolKey, pool: i128, at_most: i128) -> Result<i128, ForecastError> {
        if self.of_budgets(key, pool)? <= at_most {
            return Ok(pool);
        }
        // Past all they plan and all they were given, more spending changes nothing.
        let of_key = self.month_budgets.iter().filter(|budget| budget.key == key);
        let planned: i128 = of_key.map(|budget| budget.amount).sum();
        let items = self.input.items.iter().zip(&self.covers.moves);
        let given: i128 = items
            .filter(|(item, _)| pool_key(item) == Some(key))
            .map(|(_, moves)| moves.into)
            .sum();
        let (mut too_little, mut enough) = (pool, planned + given);
        let at_most = at_most.max(self.of_budgets(key, enough)?);
        if self.of_budgets(key, too_little)? <= at_most {
            return Ok(pool);
        }
        while enough - too_little > 1 {
            let middle = too_little + (enough - too_little) / 2;
            if self.of_budgets(key, middle)? <= at_most {
                enough = middle;
            } else {
                too_little = middle;
            }
        }
        Ok(enough)
    }
}
