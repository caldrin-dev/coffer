//! What naming whom a bill pays reads and does (bill matching design §4): the words that help to
//! choose a name, the mark "approximate", and what either opens or closes of bills already linked.

use std::collections::BTreeMap;

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{BillLink, words_since};
use coffer_domain::bills::{BillsInput, CommonWord, CommonWords, EARLY_DAYS};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanDirection, PlanItemType, PlanSpending};
use coffer_store::{
    BillMarkRecord, BillPaymentRecord, BillPaymentScope, ItemBills, PaymentRow, StoreError, StoreTx,
};
use jiff::Span;
use jiff::civil::Date;

use super::input;
use super::kept::{PlanBefore, Standing, every_date};
use crate::ledger::LedgerError;

fn is_one_off(bills: &ItemBills) -> bool {
    bills.item.schedule.item_type() == PlanItemType::OneOff
}

/// Whether the item is a bill in the month it was read at, recurring or not.
pub(crate) fn is_bill(bills: &ItemBills) -> bool {
    let item = &bills.item;
    let repeats = item.spending == Some(PlanSpending::Bill);
    item.direction == PlanDirection::Outflow && (is_one_off(bills) || repeats)
}

/// Whether the item is marked approximate, from this month on or from one to come.
pub(crate) fn is_approximate(bills: &ItemBills) -> bool {
    bills.said_mark().is_some_and(|mark| mark.approximate)
}

/// The words of the last 12 months' payments that are linked to each bill or may be its own.
pub(crate) type WordsByItem = BTreeMap<PlannedItemId, Vec<CommonWord>>;

/// What the common words are counted from.
pub(crate) struct WordsRead {
    day: Date,
    rows: Vec<PaymentRow>,
}

impl WordsRead {
    /// # Errors
    ///
    /// Storage failures. A payment that can't be read is left out.
    pub(crate) async fn read(tx: &mut StoreTx, day: Date) -> Result<Self, StoreError> {
        let since = BillPaymentScope::Since(words_since(day));
        let rows = tx.payments_for_bills(since).await?.rows;
        Ok(Self { day, rows })
    }

    /// Counts the words for `all`, and gives them back with it. That takes a while for a large
    /// household, so it is done where it holds up no other request.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Internal`] when the count panicked.
    pub(crate) async fn count(
        self,
        all: Vec<ItemBills>,
    ) -> Result<(Vec<ItemBills>, WordsByItem), LedgerError> {
        let counted = tokio::task::spawn_blocking(move || {
            let words = self.count_here(&all);
            (all, words)
        });
        // The error's text holds the panic's message, which goes nowhere.
        let counted = counted.await;
        counted.map_err(|_| LedgerError::Internal("the words of payments can't be counted"))
    }

    fn count_here(self, all: &[ItemBills]) -> WordsByItem {
        let (day, from) = (self.day, words_since(self.day));
        // A payment may come some days before its bill.
        let until = day.saturating_add(Span::new().days(EARLY_DAYS));
        let items = all.iter().map(|bills| {
            let dates = input::dates_between(bills, from, until, day);
            input::bill_item(bills, input::at_kept_amounts(bills, dates))
        });
        let of: Vec<&ItemBills> = all.iter().collect();
        let links = all.iter().flat_map(|bills| &bills.records.payments);
        let links: Vec<BillLink> = links.map(BillPaymentRecord::link).collect();
        let read = BillsInput {
            payments: input::payments(self.rows, &links),
            links,
            ..input::without_payments(day, items.collect(), &of)
        };
        let words = CommonWords::new(&read);
        let ids = all.iter().map(|bills| bills.item.id);
        ids.map(|item| (item, words.of(item))).collect()
    }
}

/// How the bills of an item stand at one moment.
pub(crate) struct BillsStanding(Standing);

impl BillsStanding {
    /// # Errors
    ///
    /// Storage failures, including a link that no longer parses.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        bills: &ItemBills,
        day: Date,
    ) -> Result<Self, StoreError> {
        let dates = every_date(bills, day);
        Ok(Self(Standing::read(tx, bills, &dates, day).await?))
    }

    /// The days of the bills that were paid before and are open now.
    pub(crate) fn opened_since(&self, before: &Self) -> Vec<Date> {
        self.0.opened_since(&before.0)
    }

    /// The bills that were paid in part before and are closed now, each with what was left of it.
    pub(crate) fn closed_since(&self, before: &Self) -> Vec<(Date, Money)> {
        self.0.closed_since(&before.0)
    }

    /// From which month on it counts that `bills`, which stand so, are `approximate` or no longer
    /// are, when that is said in `month` (design §5). Marking counts from the first open bill, so
    /// that what was paid of it in part is all of it. Taking it off opens no bill that one payment
    /// paid whole: `None` for a one-off that is paid like that, whose only bill keeps its mark on
    /// whatever day it is due.
    pub(crate) fn counts_from(
        &self,
        bills: &ItemBills,
        approximate: bool,
        month: CalendarMonth,
    ) -> Option<CalendarMonth> {
        if !approximate && is_one_off(bills) {
            return (!self.0.is_paid_by_mark()).then_some(month);
        }
        let from = if approximate {
            self.0.first_open()
        } else {
            Some(self.0.exact_from(bills.item.id, month.first_day()))
        };
        let from = from.and_then(|from| CalendarMonth::of(from).ok());
        Some(from.unwrap_or(month))
    }
}

/// Writes `mark`, said in `month`, and records in `changes` what the matching keeps of the bills
/// already paid.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn write_mark(
    tx: &mut StoreTx,
    mark: &BillMarkRecord,
    month: CalendarMonth,
    changes: AuditChanges,
) -> Result<AuditChanges, LedgerError> {
    if mark.counts_from().is_none() {
        tx.add_bill_mark(mark).await?;
        return Ok(changes);
    }
    let plan = PlanBefore::read(tx, mark.item, mark.written_on, month).await?;
    tx.add_bill_mark(mark).await?;
    plan.keep(tx, mark.at, changes).await
}
