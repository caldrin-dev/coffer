//! What each date of an item costs, what is still needed of it and what paid it, as
//! [`Bills`](bills::Bills) says: the one place that reads that for the forecast, free money, the
//! projection, what is coming, the buckets, covers and what needs a look.
//!
//! A bill says itself what it costs, which stays what it was when it was paid, whatever is planned
//! since. A date after the last bill of its item is to come, at what is planned. One missing before
//! that is no bill, and owes nothing. A budget and income have no bills, so theirs cost what is
//! planned, as a hypothetical item's do.

use jiff::civil::Date;

use super::reduction::{ItemAdjustment, is_bill};
use super::{
    CategorySpent, CoverInput, ForecastError, ForecastInput, ItemInput, PaidBy, SpentTransaction,
    money,
};
use crate::bills::{self, BillState, ClosedBy, PaidWith};
use crate::fx::RateBook;
use crate::plan::{CalendarMonth, EmergencyFunds};

/// One occurrence of a stored recurring bill or one-off outflow, in minor units.
pub(super) struct PaidOccurrence<'a> {
    pub(super) cost: i128,
    /// What was spent on it: what payments paid, or all it costs when it was paid in a way that
    /// coffer doesn't see.
    pub(super) spent: i128,
    /// What is left to pay, before covers.
    pub(super) left: i128,
    /// `None` while there is nothing to say of it.
    pub(super) bill: Option<&'a bills::Bill>,
}

impl ForecastInput {
    /// Only what matching payments to bills reads, at `as_of`. It has no account, so it is for
    /// [`MonthsInput::this_month`](super::MonthsInput::this_month), and never for a forecast.
    /// `covers` are read because what a settled bill takes of the spending depends on what its
    /// money was lent to.
    #[must_use]
    pub fn to_match_bills(
        as_of: Date,
        items: Vec<ItemInput>,
        category_spent: Vec<CategorySpent>,
        spent_transactions: Vec<SpentTransaction>,
        earliest_transaction: Option<Date>,
        covers: Vec<CoverInput>,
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
            received_transactions: Vec::new(),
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
            covers,
            cover_months: None,
        }
    }
}

impl ItemAdjustment {
    /// What the date `on` of `item`, the item of this adjustment, costs, paid or not. `None` for
    /// one that is no bill.
    pub(super) fn cost_on(&self, item: &ItemInput, on: Date) -> Option<i128> {
        if let Some(bill) = self.bill_on(on) {
            return Some(i128::from(bill.amount.minor_units));
        }
        let is_missing = is_bill(item) && self.last_bill_on.is_some_and(|last| on <= last);
        (!is_missing).then_some(i128::from(item.amount.minor_units))
    }

    /// What is still needed for the date `on` of `item`, one from `as_of` on or in a budget's
    /// month. `None` for one that no longer counts.
    pub(super) fn needed_on(&self, item: &ItemInput, on: Date) -> Option<i128> {
        if self.is_settled(on) || self.paid_ahead.binary_search(&on).is_ok() {
            return None;
        }
        match self.bill_on(on) {
            Some(bill) if matches!(bill.state, BillState::ToCome | BillState::Open) => {
                Some(i128::from(bill.held_minor))
            }
            // A paid one gets here only on the last day of a closed month, where it isn't paid
            // ahead. Of that forecast only the doubts are read, and they are about it too.
            _ => self.cost_on(item, on),
        }
    }
}

/// The occurrences of `item`, a stored bill or one-off, in `month`, by date.
pub(super) fn occurrences_paid<'a>(
    item: &'a ItemInput,
    adjustment: &'a ItemAdjustment,
    month: CalendarMonth,
) -> impl Iterator<Item = PaidOccurrence<'a>> {
    let dates = item.occurrences_in(month).into_iter();
    dates.filter_map(move |on| {
        let cost = adjustment.cost_on(item, on)?;
        let bill = adjustment.bill_on(on);
        let (spent, left) = bill.map_or((0, cost), |bill| match bill.closed_by {
            Some(ClosedBy::SaidPaidAnotherWay | ClosedBy::PaidOutside) => (cost, 0),
            _ => (bill.paid_minor.into(), bill.left_minor.into()),
        });
        Some(PaidOccurrence {
            cost,
            spent,
            left,
            bill,
        })
    })
}

/// The payment to name for `bill` once payments paid it, though several may have: the largest, and
/// of equal ones the first. `None` for one that is open, whatever was paid of it.
pub(super) fn largest_payment(bill: &bills::Bill) -> Option<&PaidWith> {
    let is_paid = matches!(
        bill.closed_by?,
        ClosedBy::FullPayment | ClosedBy::ApproximatePayment | ClosedBy::SaidPaidInFull
    );
    let payments = bill.paid_by.iter().rev().filter(|_| is_paid);
    payments.max_by_key(|one| one.amount_minor)
}

/// What paid `bill`, if payments did: [`largest_payment`], with what that one paid of it.
pub(super) fn paid_by(bill: &bills::Bill) -> Result<Option<PaidBy>, ForecastError> {
    let currency = bill.amount.currency;
    let Some(one) = largest_payment(bill) else {
        return Ok(None);
    };
    let paid = i128::from(one.amount_minor);
    Ok(Some(PaidBy {
        transaction: one.transaction,
        posted_on: one.posted_on,
        amount: money(paid, currency)?,
        difference: money(paid - i128::from(bill.amount.minor_units), currency)?,
    }))
}
