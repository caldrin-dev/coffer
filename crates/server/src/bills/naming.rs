//! What naming whom a bill pays reads and does (bill matching design §4): the words that help to
//! choose a name, the mark "approximate", and what either opens or closes of bills already linked.

use std::collections::BTreeMap;
use std::num::NonZero;
use std::thread::available_parallelism;

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{Bill, BillLink, BillState, Bills, words_since};
use coffer_domain::bills::{BillsInput, CommonWord, CommonWords, EARLY_DAYS};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::money::Money;
use coffer_domain::plan::{PlanDirection, PlanItemType, PlanSpending};
use coffer_store::{
    BillMarkRecord, BillMarkState, BillPaymentRecord, BillPaymentScope, ItemBills, PaymentRow,
    StoreError, StoreTx,
};
use jiff::Span;
use jiff::civil::Date;

use super::input;
use super::kept::every_date;
use crate::ledger::LedgerError;
use crate::places::kept;
use crate::tasks::{Outliving, Place};

/// The places words are counted in: a few for the whole server, as each count keeps a processor
/// busy and holds a year of payments. One processor is left for all else, if there is another.
pub(crate) fn count_places() -> Outliving {
    let processors = available_parallelism().map_or(1, NonZero::get);
    Outliving::at_most(processors.saturating_sub(1).max(1))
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

/// Whether the item is marked approximate now. The mark counts for no month.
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
/// `place` and what its request holds itself, to its end.
async fn count_in<T: Send + 'static>(
    place: Place,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, LedgerError> {
    let of_request = kept();
    let counted = tokio::task::spawn_blocking(move || {
        let _held = (place, of_request);
        work()
    });
    // The error's text holds the panic's message, which goes nowhere.
    let counted = counted.await;
    counted.map_err(|_| LedgerError::Internal("the words of payments can't be counted"))
}

/// How the bills of an item stand at one moment, by the payments that count then, as whoever reads
/// them is told. A payment that may be a duplicate or is a transfer closes none of them, and a
/// paused item owes none.
pub(crate) struct BillsStanding(BTreeMap<Date, Bill>);

impl BillsStanding {
    /// # Errors
    ///
    /// Storage failures, including a link that no longer parses.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        bills: &ItemBills,
        day: Date,
    ) -> Result<Self, StoreError> {
        let linked = bills.records.payments.iter().map(|one| one.transaction);
        let linked: Vec<TransactionId> = linked.collect();
        // A payment may pay other items' bills too, and counts for no more than it is.
        let links = tx.bill_payments_of(&linked).await?;
        let links: Vec<BillLink> = links.iter().map(BillPaymentRecord::link).collect();
        let scope = BillPaymentScope::These(&linked);
        let rows = tx.payments_for_bills(scope).await?.rows;
        let dates = input::at_kept_amounts(bills, every_date(bills, day));
        let items = vec![input::bill_item(bills, dates)];
        let read = Bills::new(&BillsInput {
            payments: input::payments(rows, &links),
            links,
            ..input::without_payments(day, items, &[bills])
        });
        let bills = read.iter().map(|bill| (bill.id.on, bill.clone()));
        Ok(Self(bills.collect()))
    }

    /// Whether there is a bill on that day that nothing closed.
    pub(super) fn is_open(&self, on: Date) -> bool {
        self.0.get(&on).is_some_and(is_open)
    }

    /// The days of the bills that were paid before and are open now.
    pub(crate) fn opened_since(&self, before: &Self) -> Vec<Date> {
        let was_paid = before.0.iter();
        let was_paid = was_paid.filter(|(_, bill)| bill.state == BillState::Paid);
        let opened = was_paid.filter(|(on, _)| self.0.get(on).is_some_and(is_open));
        opened.map(|(on, _)| *on).collect()
    }

    /// The bills that were paid in part before and are closed now, each with what was left of it.
    pub(crate) fn closed_since(&self, before: &Self) -> Vec<(Date, Money)> {
        let was_open = before.0.iter();
        let was_open = was_open.filter(|(_, bill)| is_open(bill) && bill.paid_minor > 0);
        let closed = was_open.filter(|(on, _)| self.0.get(on).is_some_and(|bill| !is_open(bill)));
        let left = closed.map(|(on, bill)| {
            let left = Money {
                minor_units: bill.left_minor,
                currency: bill.amount.currency,
            };
            (*on, left)
        });
        left.collect()
    }
}

fn is_open(bill: &Bill) -> bool {
    matches!(bill.state, BillState::Open | BillState::ToCome)
}

/// Writes `mark` of `bills`, and records it in `changes`.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn write_mark(
    tx: &mut StoreTx,
    bills: &ItemBills,
    mark: &BillMarkRecord,
    changes: AuditChanges,
) -> Result<AuditChanges, StoreError> {
    tx.set_bill_mark(mark).await?;
    Ok(match mark.state {
        BillMarkState::Proposed => changes.set("approximate_proposed", true),
        BillMarkState::Said => {
            changes.change("approximate", bills.is_approximate(), mark.approximate)
        }
    })
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use std::sync::{Arc, mpsc};

    use coffer_domain::ids::AgentTokenId;
    use coffer_store::Credential;

    use super::*;
    use crate::places::{Needs, Places, holding};

    /// The request goes away while its count goes on.
    #[tokio::test]
    async fn a_count_keeps_its_place_and_its_requests_to_its_end() {
        let one = Credential::Agent(AgentTokenId::new());
        let requests = Arc::new(Places::default());
        let reading = Needs {
            running: true,
            ..Needs::NOTHING
        };
        let of_request = requests.enter(one).unwrap().hold(reading).await.unwrap();
        let places = count_places();
        let mut held = Vec::new();
        while places.has_room() {
            held.push(places.place().await.unwrap());
        }
        let (go_on, waits) = mpsc::channel::<()>();
        let work = move || waits.recv().unwrap();
        let count = count_in(held.pop().unwrap(), work);
        let request = tokio::spawn(holding(of_request, count));
        tokio::task::yield_now().await;
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert!(!places.has_room(), "its count still goes on");
        assert_eq!(requests.entered(one), 1, "and counts among its token's");

        go_on.send(()).unwrap();
        assert!(places.place().await.is_some(), "it is through");
        while requests.entered(one) > 0 {
            tokio::task::yield_now().await;
        }
    }
}
