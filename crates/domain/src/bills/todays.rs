//! What [`Bills`](super::Bills) holds only while today's rules build it (design §14, step 7): the
//! forecast's R9b and R9c, whose answers the new rules replace. Step 9 swaps the builder and takes
//! this file away.

use std::collections::BTreeMap;

use super::state::PaidWith;
use crate::ids::CategoryId;
use crate::money::Currency;
use crate::plan::CalendarMonth;

/// What only today's rules say of one bill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ByTodaysRules {
    /// A payment that fits it and may be a budget's spending all the same, so it paid nothing. The
    /// new rules offer [`may_be_paid_by`](super::Bill::may_be_paid_by) instead.
    pub unclear: Option<PaidWith>,
    /// Dated before the first transaction anyone can see, so nothing can say it was paid or not and
    /// nothing is held for it. By the new rules no bill is older than its item's `owed_from`.
    pub before_history: bool,
}

/// The budgets of one category and currency in one month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BudgetsOf {
    pub month: CalendarMonth,
    pub category: CategoryId,
    pub currency: Currency,
}

/// What bills take of what was spent on [`BudgetsOf`], in minor units. Readers use two rules for
/// the month that isn't over, so both answers are here. By the new rules there is one,
/// [`Bills::spending`](super::Bills::spending).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Taken {
    /// For the forecast, free money, the projection and the month's own buckets. It may be more
    /// than was spent: the budgets then find nothing left.
    pub in_the_forecast: i128,
    /// For the rollovers and the budgets that repeat less often than monthly, which add months up:
    /// a bill settled as paid takes no more than there is. In a closed month it is the same as
    /// `in_the_forecast`.
    pub in_the_months: i128,
    /// A bill settled as paid decided some of it, because no transaction says what paid it.
    pub is_assumed: bool,
}

/// [`Taken`] for each month, category and currency that spent anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakenFromBudgets(BTreeMap<BudgetsOf, Taken>);

impl TakenFromBudgets {
    /// Nothing for budgets where nothing was spent.
    #[must_use]
    pub fn of(&self, budgets: BudgetsOf) -> Taken {
        self.0.get(&budgets).copied().unwrap_or_default()
    }

    /// By month, then category and currency.
    pub fn iter(&self) -> impl Iterator<Item = (BudgetsOf, Taken)> {
        self.0.iter().map(|(&budgets, &taken)| (budgets, taken))
    }
}

impl FromIterator<(BudgetsOf, Taken)> for TakenFromBudgets {
    fn from_iter<I: IntoIterator<Item = (BudgetsOf, Taken)>>(rows: I) -> Self {
        Self(rows.into_iter().collect())
    }
}
