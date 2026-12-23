//! What paid each bill of a month, as the forecast matches it. The month's buckets and plan
//! versus actual read it from here, so neither can disagree with the forecast about a payment.

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::claims::{Claims, budget_runs};
use super::reduction::{ItemAdjustment, PoolKey, reduce};
use super::settled::settlement_of;
use super::{
    CategorySpent, ForecastError, ForecastInput, ItemInput, LineSource, PaidBy, SpentTransaction,
    money, months_after,
};
use crate::fx::RateBook;
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::{CalendarMonth, EmergencyFunds, PlanDirection, PlanSpending, SettlementKind};

/// One occurrence of a stored recurring bill or one-off outflow, and what paid it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaidOccurrence {
    pub source: LineSource,
    pub on: Date,
    pub planned: Money,
    /// `None` when no transaction matched it, or a person settled it.
    pub paid: Option<PaidBy>,
    /// What a person said of its month.
    pub settled: Option<SettlementKind>,
}

/// What bills and one-offs take from a month's spending in one category, which is then no
/// budget's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakenByBills {
    pub month: CalendarMonth,
    pub category: CategoryId,
    pub amount: Money,
}

impl ForecastInput {
    /// Only what matching payments to bills reads, at `as_of`. It has no account, so it is for
    /// [`bills_paid_in`] and [`taken_by_bills`], and never for a forecast.
    #[must_use]
    pub fn to_match_bills(
        as_of: Date,
        items: Vec<ItemInput>,
        category_spent: Vec<CategorySpent>,
        spent_transactions: Vec<SpentTransaction>,
        earliest_transaction: Option<Date>,
    ) -> Self {
        Self {
            today: as_of,
            as_of,
            // Far enough for every bill a payment may have paid early.
            horizon_months: 1,
            include_income: false,
            emergency_funds: EmergencyFunds::new(),
            stale_after_days: 0,
            accounts: Vec::new(),
            items,
            category_spent,
            spent_transactions,
            loose_ends: Vec::new(),
            last_month_loose_ends: Vec::new(),
            earliest_transaction,
            newer_spending: Vec::new(),
            rule_filed_transfers: Vec::new(),
            links_with_leg_removed: Vec::new(),
            cross_currency_links: Vec::new(),
            rates: RateBook::default(),
            unbound: Vec::new(),
            feeds: Vec::new(),
        }
    }
}

/// Each occurrence in `month` of a stored bill or one-off in `input`, and what paid it, as the
/// forecast at `input.as_of` (the month's last day, or today) matches them. By date, and in the
/// items' order on the same day.
///
/// # Errors
/// Returns [`ForecastError::OutOfRange`] when a total does not fit in `i64`.
pub fn bills_paid_in(
    input: &ForecastInput,
    month: CalendarMonth,
) -> Result<Vec<PaidOccurrence>, ForecastError> {
    let end_exclusive = months_after(input.as_of, input.horizon_months);
    let reduction = reduce(input, end_exclusive, input.as_of)?;
    let mut bills: Vec<PaidOccurrence> = input
        .items
        .iter()
        .zip(&reduction.by_item)
        .filter(|(item, _)| is_stored_bill(item))
        .flat_map(|(item, adjustment)| occurrences_paid(item, adjustment, month))
        .collect();
    bills.sort_by_key(|bill| bill.on);
    Ok(bills)
}

/// What the stored bills and one-offs take from each month's spending before a budget has any of
/// it, one of `months` per calendar month, oldest first. Each is an input at the month's last day,
/// or today, whose `category_spent` holds the whole month's spending, and it takes what the
/// forecast at that `as_of` takes: what paid a bill, what an unclear payment holds beyond its
/// bill, and what a bill settled as paid claims, with the same floor.
///
/// A payment comes out of the month it was posted in, and it is posted in one, so no two months
/// take it. A settled bill nothing fits can claim from the month before its own, its own and the
/// one after, so here, unlike in one forecast, a month claims only what the months before it in
/// `months` didn't, and only while a budget runs in the category. When its payment is found after
/// that, what it claimed is given back: in the payment's month, or, with no budget running then,
/// in the months that lost it. And it claims no more than there is, where the forecast's budgets
/// just find nothing left.
///
/// # Errors
/// Returns [`ForecastError::OutOfRange`] when a total does not fit in `i64`.
pub fn taken_by_bills(
    months: impl IntoIterator<Item = ForecastInput>,
) -> Result<Vec<TakenByBills>, ForecastError> {
    let mut claims = Claims::default();
    let mut taken: BTreeMap<(CalendarMonth, PoolKey), i128> = BTreeMap::new();
    for input in months {
        let in_month = CalendarMonth::of(input.as_of).map_err(|_| ForecastError::OutOfRange)?;
        let left = claims.left_in(&input, in_month, |key| budget_runs(&input, in_month, key))?;
        for (&key, &spent) in &left.spent {
            let on_budgets = left.on_budgets.get(&key).copied().unwrap_or_default();
            *taken.entry((in_month, key)).or_default() += spent - on_budgets;
        }
        for (month, key, back) in left.given_back {
            *taken.entry((month, key)).or_default() -= back;
        }
    }
    taken
        .into_iter()
        .filter(|&(_, minor)| minor != 0)
        .map(|((month, (category, currency)), minor)| {
            Ok(TakenByBills {
                month,
                category,
                amount: money(minor, currency)?,
            })
        })
        .collect()
}

/// A stored outflow that isn't a budget. A goal has no occurrences, so it lists none.
fn is_stored_bill(item: &ItemInput) -> bool {
    matches!(item.source, LineSource::PlannedItem { .. })
        && item.direction == PlanDirection::Outflow
        && item.spending != Some(PlanSpending::Budget)
}

/// Each occurrence of `item`, a stored bill or one-off, in `month`, and what paid it.
pub(super) fn occurrences_paid(
    item: &ItemInput,
    adjustment: &ItemAdjustment,
    month: CalendarMonth,
) -> impl Iterator<Item = PaidOccurrence> {
    item.occurrences_in(month)
        .into_iter()
        .map(move |on| PaidOccurrence {
            source: item.source,
            on,
            planned: item.amount,
            paid: adjustment
                .payments
                .iter()
                .find(|payment| payment.on == on)
                .and_then(|payment| payment.paid_by),
            settled: settlement_of(item, on),
        })
}
