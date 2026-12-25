//! What naming whom a bill pays reads and does (bill matching design §4): the words that help to
//! choose a name, the mark "approximate", and what either opens or closes of bills already linked.

use std::collections::BTreeMap;

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{BillLink, words_since};
use coffer_domain::bills::{BillPayment, BillsInput, CommonWord, CommonWords, EARLY_DAYS};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanDirection, PlanItemType, PlanSpending};
use coffer_store::{BillPaymentRecord, BillPaymentScope, ItemBills, StoreError, StoreTx};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::input;
use super::kept::{PlanBefore, Standing, every_date};
use crate::ledger::LedgerError;

/// Whether the item is a bill in the month it was read at, recurring or not.
pub(crate) fn is_bill(bills: &ItemBills) -> bool {
    let item = &bills.item;
    let is_one_off = item.schedule.item_type() == PlanItemType::OneOff;
    let repeats = item.spending == Some(PlanSpending::Bill);
    item.direction == PlanDirection::Outflow && (is_one_off || repeats)
}

/// Whether the item is marked approximate, from this month on or from one to come.
pub(crate) fn is_approximate(bills: &ItemBills) -> bool {
    let last = bills.approximate.iter().map(|(from, _)| *from).max();
    last.is_some_and(|last| bills.is_approximate_in(last))
}

/// The words of the last 12 months' payments that are linked to each of `all` or may be its own.
///
/// # Errors
///
/// Storage failures. A payment that can't be read is left out.
pub(crate) async fn common_words(
    tx: &mut StoreTx,
    all: &[ItemBills],
    day: Date,
) -> Result<BTreeMap<PlannedItemId, Vec<CommonWord>>, StoreError> {
    let from = words_since(day);
    // A payment may come some days before its bill.
    let until = day.saturating_add(Span::new().days(EARLY_DAYS));
    let items = all.iter().map(|bills| {
        let dates = input::dates_between(bills, from, until, day);
        input::bill_item(bills, input::at_kept_amounts(bills, dates))
    });
    let of: Vec<&ItemBills> = all.iter().collect();
    let links = all.iter().flat_map(|bills| &bills.records.payments);
    let links: Vec<BillLink> = links.map(BillPaymentRecord::link).collect();
    let rows = tx.payments_for_bills(BillPaymentScope::Since(from)).await?;
    let payments: Vec<BillPayment> = input::payments(rows.rows, &links);
    let read = BillsInput {
        payments,
        links,
        ..input::without_payments(day, items.collect(), &of)
    };
    let words = CommonWords::new(&read);
    let words = all
        .iter()
        .map(|bills| (bills.item.id, words.of(bills.item.id)));
    Ok(words.collect())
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

    /// Marks `item`, whose bills stand so, approximate or takes the mark off, and answers from
    /// which month on (design §5). Marking counts from its first open bill, so that what was paid
    /// of it in part is all of it. Taking it off opens no bill that one payment paid whole.
    /// `day` is the household's day, in `month`. Records in `changes` what the matching keeps.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn mark(
        &self,
        tx: &mut StoreTx,
        item: PlannedItemId,
        approximate: bool,
        (day, month): (Date, CalendarMonth),
        now: Timestamp,
        changes: AuditChanges,
    ) -> Result<(AuditChanges, CalendarMonth), LedgerError> {
        let from = if approximate {
            self.0.first_open()
        } else {
            Some(self.0.exact_from(item, month.first_day()))
        };
        let from = from.and_then(|from| CalendarMonth::of(from).ok());
        let from = from.unwrap_or(month);
        let plan = PlanBefore::read(tx, item, day, month).await?;
        tx.mark_approximate(item, day, from, approximate).await?;
        Ok((plan.keep(tx, now, changes).await?, from))
    }
}
