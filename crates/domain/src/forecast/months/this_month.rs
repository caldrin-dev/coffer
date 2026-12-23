//! What the forecast says of today's month, which a record of the months before it must not
//! contradict: a payment comes off one month's budgets, whichever of the two reads it.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::{OccurrenceId, Pool, occurrence_of};
use crate::forecast::bill_matching::{Bill, Seen};
use crate::forecast::reduction::{PoolKey, reduce};
use crate::forecast::{ForecastError, ForecastInput, ItemInput, SpentTransaction, months_after};
use crate::ids::{CategoryId, TransactionId};
use crate::plan::CalendarMonth;

/// One transaction's spending in one category.
type RowId = (TransactionId, CategoryId);

/// Today's month as the forecast reads it.
pub(super) struct ThisMonth {
    month: CalendarMonth,
    /// Its bills, and any after, that the forecast found paid by a payment of an earlier month.
    paid_early: BTreeSet<OccurrenceId>,
    /// What the forecast gave to its bills, and any after, whenever it was posted.
    paid_with: BTreeSet<RowId>,
    /// Every payment the forecast took for a bill, whichever month's.
    took: BTreeSet<RowId>,
    /// What its bills leave to its budgets.
    pub(super) pools: BTreeMap<PoolKey, Pool>,
}

impl ThisMonth {
    pub(super) fn read(input: &ForecastInput) -> Result<Self, ForecastError> {
        let month = CalendarMonth::of(input.as_of).map_err(|_| ForecastError::OutOfRange)?;
        let end_exclusive = months_after(input.as_of, input.horizon_months);
        let reduction = reduce(input, end_exclusive, input.as_of.last_of_month())?;
        let matching = &reduction.matching;
        let mut read = Self {
            month,
            paid_early: BTreeSet::new(),
            paid_with: BTreeSet::new(),
            took: BTreeSet::new(),
            pools: BTreeMap::new(),
        };
        for (position, (bill, seen)) in reduction.bills.iter().zip(&matching.seen).enumerate() {
            let at = match *seen {
                Seen::Paid(at, _) => Some(at),
                _ => matching.settled_payments.get(&position).copied(),
            };
            let Some(row) = at.and_then(|at| input.spent_transactions.get(at)) else {
                continue;
            };
            read.took.insert(id_of(row));
            if bill.on >= month.first_day()
                && let Some(occurrence) = occurrence_of(&input.items, bill)
            {
                if row.posted_on < month.first_day() {
                    read.paid_early.insert(occurrence);
                }
                read.paid_with.insert(id_of(row));
            }
        }
        for (&key, &spent) in &reduction.spent {
            let of_key = |pools: &BTreeMap<PoolKey, i128>| pools.get(&key).copied().unwrap_or(0);
            // Bills claim no more than there is, where the forecast's budgets just find nothing
            // left.
            let on_budgets =
                of_key(&reduction.left_to_budgets).max(of_key(&reduction.unclaimed).min(0));
            read.pools.insert(
                key,
                Pool {
                    spent,
                    on_budgets,
                    claimed: 0,
                },
            );
        }
        Ok(read)
    }

    /// Whether `on` is in this month or after it.
    pub(super) fn holds(&self, on: Date) -> bool {
        on >= self.month.first_day()
    }

    /// Whether the forecast found `bill`, one of this month's or after, paid by a payment of an
    /// earlier month.
    pub(super) fn paid_early(&self, items: &[ItemInput], bill: &Bill) -> bool {
        occurrence_of(items, bill).is_some_and(|one| self.paid_early.contains(&one))
    }

    /// Whether the forecast gave `row` to one of this month's bills.
    pub(super) fn paid_with(&self, row: &SpentTransaction) -> bool {
        self.paid_with.contains(&id_of(row))
    }

    /// Whether the forecast took `row` for a bill.
    pub(super) fn took(&self, row: &SpentTransaction) -> bool {
        self.took.contains(&id_of(row))
    }
}

fn id_of(row: &SpentTransaction) -> RowId {
    (row.transaction, row.category)
}
