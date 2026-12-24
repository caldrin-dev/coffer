//! What paid each bill of a month, or who closed it, as [`Bills`](bills::Bills) says for the
//! buckets, covers and what needs a look.

use jiff::civil::Date;

use super::reduction::ItemAdjustment;
use super::{CategorySpent, CoverInput, ForecastInput, ItemInput, PaidBy, SpentTransaction};
use crate::bills;
use crate::fx::RateBook;
use crate::plan::{CalendarMonth, EmergencyFunds, SettlementKind};

/// What paid one occurrence of a stored recurring bill or one-off outflow.
pub(super) struct PaidOccurrence {
    /// The day it is planned for.
    pub(super) on: Date,
    /// `None` when no transaction matched it, or a person settled it.
    pub(super) paid: Option<PaidBy>,
    /// What a person said of its month.
    pub(super) settled: Option<SettlementKind>,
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

/// Each occurrence of `item`, a stored bill or one-off, in `month`, and what paid it.
pub(super) fn occurrences_paid(
    item: &ItemInput,
    adjustment: &ItemAdjustment,
    month: CalendarMonth,
) -> impl Iterator<Item = PaidOccurrence> {
    item.occurrences_in(month)
        .into_iter()
        .map(move |on| PaidOccurrence {
            on,
            paid: adjustment
                .payments
                .iter()
                .find(|payment| payment.on == on)
                .and_then(|payment| payment.paid_by),
            settled: adjustment.bill_on(on).and_then(bills::Bill::closed_by_word),
        })
}
