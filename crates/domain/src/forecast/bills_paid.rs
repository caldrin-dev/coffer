//! What paid each bill of a month, as the forecast or a closed month's record matches it.

use jiff::civil::Date;

use super::reduction::{ItemAdjustment, reduce};
use super::settled::settlement_of;
use super::{
    CategorySpent, ForecastError, ForecastInput, ItemInput, LineSource, PaidBy, SpentTransaction,
    months_after,
};
use crate::fx::RateBook;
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

impl ForecastInput {
    /// Only what matching payments to bills reads, at `as_of`. It has no account, so it is for
    /// [`bills_paid_in`] and [`MonthsInput::this_month`](super::MonthsInput::this_month), and never
    /// for a forecast.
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
/// forecast at `input.as_of` matches them. By date, and in the items' order on the same day.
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
