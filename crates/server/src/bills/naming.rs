//! What naming whom a bill pays reads and does (bill matching design §4): the words that help to
//! choose a name, the mark "approximate", and what either opens or closes of bills already linked.

use std::collections::BTreeMap;
use std::time::Duration;

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{BillLink, BillSaid, words_since};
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
use crate::tasks::{Outliving, Place};

/// How long a request waits for its turn to have words counted: as long as one may wait in all
/// (limits spec §3.2).
const COUNT_WAIT: Duration = Duration::from_secs(25);

/// The places words are counted in: a few for the whole server, as each count keeps a processor
/// busy and holds a year of payments.
pub(crate) fn count_places() -> Outliving {
    Outliving::waiting(COUNT_WAIT)
}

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

    /// Counts the words for `all` in `place`, and gives them back with it. That takes a while for a
    /// large household, so it is done where it holds up no other request.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Internal`] when the count panicked.
    pub(crate) async fn count(
        self,
        all: Vec<ItemBills>,
        place: Place,
    ) -> Result<(Vec<ItemBills>, WordsByItem), LedgerError> {
        let count = move || {
            let words = self.count_here(&all);
            (all, words)
        };
        count_in(place, count).await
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

/// Does `work` on a thread that may be held up. It goes on when its request goes away, so it holds
/// `place` itself, to its end.
async fn count_in<T: Send + 'static>(
    place: Place,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, LedgerError> {
    let counted = tokio::task::spawn_blocking(move || {
        let _held = place;
        work()
    });
    // The error's text holds the panic's message, which goes nowhere.
    let counted = counted.await;
    counted.map_err(|_| LedgerError::Internal("the words of payments can't be counted"))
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
    /// paid whole: `None` for a one-off that is paid like that, whose only bill is approximate
    /// until it is opened, on whatever day it is due.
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

/// The closings of `bills` once the mark is taken off: those there are, and each bill that is
/// approximate and that a payment or somebody's word closed. One whose day the plan doesn't have
/// for now is among them, as it may come back.
fn closings_without_mark(bills: &ItemBills) -> BTreeMap<Date, bool> {
    let paid = bills.records.payments.iter().map(|one| one.bill.on);
    let answers = bills.records.answers.iter().map(|one| one.answer);
    let answered = answers.filter(|one| one.said != BillSaid::StillOwed);
    let closed = paid.chain(answered.map(|one| one.bill.on));
    let mut closings = bills.closings.clone();
    closings.extend(
        closed
            .filter(|on| bills.is_approximate_on(*on))
            .map(|on| (on, false)),
    );
    closings
}

/// Writes `mark` of `bills`, said in `month`, and records in `changes` what the matching keeps of
/// the bills already paid.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn write_mark(
    tx: &mut StoreTx,
    bills: &ItemBills,
    mark: &BillMarkRecord,
    month: CalendarMonth,
    changes: AuditChanges,
) -> Result<AuditChanges, LedgerError> {
    let plan = if mark.counts_from().is_some() {
        Some(PlanBefore::read(tx, mark.item, mark.written_on, month).await?)
    } else {
        None
    };
    tx.add_bill_mark(mark).await?;
    if is_approximate(bills) && !mark.approximate {
        let closings = closings_without_mark(bills);
        tx.set_bill_closings(mark.item, &closings).await?;
    }
    match plan {
        Some(plan) => plan.keep(tx, mark.at, changes).await,
        None => Ok(changes),
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// The request goes away while its count goes on.
    #[tokio::test]
    async fn a_count_keeps_its_place_to_its_end() {
        let places = count_places();
        let mut held = Vec::new();
        while places.has_room() {
            held.push(places.place().await.unwrap());
        }
        let (go_on, waits) = mpsc::channel::<()>();
        let work = move || waits.recv().unwrap();
        let request = tokio::spawn(count_in(held.pop().unwrap(), work));
        tokio::task::yield_now().await;
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert!(!places.has_room(), "its count still goes on");

        go_on.send(()).unwrap();
        assert!(places.place().await.is_some(), "it is through");
    }
}
