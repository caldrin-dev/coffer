//! What bills leave a category's budgets over several months, a bill settled as paid counted once.
//!
//! One forecast sees one month. When no transaction fits a bill a person settled as paid, it
//! charges the bill to what its category spent, and it can do so in the month before the bill's,
//! in its own and in the next. A later month may then find the payment itself. So each settled
//! occurrence has one record of the months it was charged to and how much, and a month takes only
//! what that record leaves to take.

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::reduction::{PoolKey, Reduction, is_stored_budget, pool_key, reduce};
use super::{ForecastError, ForecastInput, LineSource, months_after};
use crate::ids::PlannedItemId;
use crate::plan::{CalendarMonth, SettlementKind};

type OccurrenceId = (PlannedItemId, Date);

/// What the budgets of a category have lost so far to one occurrence settled as paid.
#[derive(Default)]
struct Claim {
    /// By month, while a budget ran.
    lost: Vec<(CalendarMonth, i128)>,
    /// Whether a payment that fits it was posted by the last month looked at. It then claims
    /// nothing more.
    paid: bool,
}

impl Claim {
    fn total(&self) -> i128 {
        self.lost.iter().map(|&(_, amount)| amount).sum()
    }

    /// Takes up to `amount` back out of the record, the last month first.
    fn give_back(&mut self, amount: i128) -> Vec<(CalendarMonth, i128)> {
        let mut wanted = amount;
        let mut given = Vec::new();
        for (month, lost) in self.lost.iter_mut().rev() {
            let back = wanted.min(*lost);
            *lost -= back;
            wanted -= back;
            given.push((*month, back));
        }
        given
    }
}

/// What one month's bills leave to the budgets.
pub(super) struct LeftByBills {
    /// What each category and currency spent, less what its bills take. Below 0 only when refunds
    /// exceed what was spent.
    pub(super) on_budgets: BTreeMap<PoolKey, i128>,
    /// What each category and currency spent.
    pub(super) spent: BTreeMap<PoolKey, i128>,
    /// What earlier months charged to a bill whose payment came in this month, where no budget
    /// runs any more to give it back to: it goes back to the month that lost it.
    pub(super) given_back: Vec<(CalendarMonth, PoolKey, i128)>,
}

/// Every settled occurrence's record, over months given oldest first.
#[derive(Default)]
pub(super) struct Claims(BTreeMap<OccurrenceId, Claim>);

impl Claims {
    /// What the bills leave to the budgets of `month`, the one `input.as_of` is in: with nothing
    /// recorded yet, what the forecast at `input.as_of` leaves them. `runs` says whether a budget
    /// of a category is running: with none, nothing is claimed, since no budget would lose it.
    pub(super) fn left_in(
        &mut self,
        input: &ForecastInput,
        month: CalendarMonth,
        runs: impl Fn(PoolKey) -> bool,
    ) -> Result<LeftByBills, ForecastError> {
        let end_exclusive = months_after(input.as_of, input.horizon_months);
        let reduction = reduce(input, end_exclusive, input.as_of.last_of_month())?;
        let mut on_budgets = BTreeMap::new();
        let mut given_back = Vec::new();
        for &key in reduction.spent.keys() {
            let left = if runs(key) {
                self.left_to_budgets(input, month, &reduction, key)
            } else {
                for (occurrence, amount) in payments_in(input, month, &reduction, key) {
                    let claim = self.0.entry(occurrence).or_default();
                    claim.paid = true;
                    let given = claim.give_back(amount);
                    given_back.extend(given.into_iter().map(|(month, back)| (month, key, back)));
                }
                pool(&reduction.unclaimed, key)
            };
            on_budgets.insert(key, left);
        }
        Ok(LeftByBills {
            on_budgets,
            spent: reduction.spent,
            given_back,
        })
    }

    /// What `key`'s bills leave to its budgets, one of which is running.
    fn left_to_budgets(
        &mut self,
        input: &ForecastInput,
        month: CalendarMonth,
        reduction: &Reduction,
        key: PoolKey,
    ) -> i128 {
        let mut unclaimed = pool(&reduction.unclaimed, key);
        // What each occurrence takes this month: the payments, then the claims.
        let mut takes = Vec::new();
        for (occurrence, amount) in payments_in(input, month, reduction, key) {
            let claim = self.0.entry(occurrence).or_default();
            claim.paid = true;
            // The payment came out of this month's spending, and what it was charged before is
            // that same money.
            let back = amount.min(claim.total());
            unclaimed += back;
            takes.push((occurrence, amount - back));
        }
        let mut left = unclaimed;
        for (position, occurrence, amount) in settled_bills(input, reduction, key) {
            let claim = self.0.entry(occurrence).or_default();
            if let Some(&charge) = reduction.matching.settled_charges.get(&position)
                && !claim.paid
            {
                let wanted = charge.min(amount - claim.total()).max(0);
                left -= wanted;
                takes.push((occurrence, wanted));
            }
        }
        // As in the forecast, settling leaves the budgets no less than the floor. And bills claim
        // no more than there is, where the forecast's budgets just find nothing left.
        let on_budgets = left
            .max(pool(&reduction.left_to_budgets, key))
            .max(unclaimed.min(0));
        let mut not_taken = on_budgets - left;
        for (occurrence, wanted) in takes.into_iter().rev() {
            let took = (wanted - not_taken).max(0);
            not_taken -= wanted - took;
            self.0
                .entry(occurrence)
                .or_default()
                .lost
                .push((month, took));
        }
        on_budgets
    }
}

fn pool(pools: &BTreeMap<PoolKey, i128>, key: PoolKey) -> i128 {
    pools.get(&key).copied().unwrap_or_default()
}

/// The occurrences of `key` settled as paid, by position in the reduction's bills, and their
/// amounts.
fn settled_bills(
    input: &ForecastInput,
    reduction: &Reduction,
    key: PoolKey,
) -> impl Iterator<Item = (usize, OccurrenceId, i128)> {
    reduction
        .bills
        .iter()
        .enumerate()
        .filter(move |(_, bill)| bill.key == key && bill.settled == Some(SettlementKind::Paid))
        .filter_map(
            |(position, bill)| match input.items.get(bill.index)?.source {
                LineSource::PlannedItem { id } => Some((position, (id, bill.on), bill.amount)),
                LineSource::Hypothetical { .. } => None,
            },
        )
}

/// The occurrences of `key` settled as paid that a payment posted by the end of `month` fits, and
/// how much of `month`'s spending it is: 0 when it was posted before. One posted later says
/// nothing yet, since it may turn out to be another bill's.
fn payments_in(
    input: &ForecastInput,
    month: CalendarMonth,
    reduction: &Reduction,
    key: PoolKey,
) -> Vec<(OccurrenceId, i128)> {
    settled_bills(input, reduction, key)
        .filter_map(|(position, occurrence, _)| {
            let at = reduction.matching.settled_payments.get(&position)?;
            let posted_in = CalendarMonth::of(input.spent_transactions.get(*at)?.posted_on).ok()?;
            let amount = reduction.matching.taken.get(at).copied()?;
            match posted_in.cmp(&month) {
                std::cmp::Ordering::Less => Some((occurrence, 0)),
                std::cmp::Ordering::Equal => Some((occurrence, amount)),
                std::cmp::Ordering::Greater => None,
            }
        })
        .collect()
}

/// Whether a stored budget of `key` is running in `month`, whether or not an occurrence falls
/// there.
pub(super) fn budget_runs(input: &ForecastInput, month: CalendarMonth, key: PoolKey) -> bool {
    input.items.iter().any(|item| {
        is_stored_budget(item)
            && pool_key(item) == Some(key)
            && item.in_force.contains_month(month)
            && item.schedule.runs_in(month)
    })
}
