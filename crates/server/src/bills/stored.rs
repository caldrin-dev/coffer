//! The bills as the stored links, answers and pauses say, by the rules of the bill matching design
//! (§2, §8), for whoever reads them. Today's forecast has its own builder until step 9 of the
//! design's plan, and nothing here writes.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{
    Bill, BillId, BillLink, BillState, Bills, BillsInput, EARLY_DAYS, WhyNotCounted,
};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::plan::CalendarMonth;
use coffer_store::{
    BillAnswerRecord, BillPaymentRecord, BillPaymentScope, ItemBills, PaymentRow, StoreTx,
};
use jiff::Span;
use jiff::civil::Date;

use super::input::{self, ReadItem};
use super::{Household, whole};
use crate::ledger::LedgerError;
use crate::places::kept;

/// Why an item has no bill on a date that somebody answered or that a payment is linked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoBill {
    /// The item owes nothing on that date, as it is paused or was then.
    Paused,
    /// The plan has no such date.
    DateGone,
    /// A row of the item can't be read.
    Unreadable,
}

/// Why a stored link pays nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkIdle {
    NoBill(NoBill),
    Rules(WhyNotCounted),
}

/// Every bill there is on one day.
pub(crate) struct StoredBills {
    pub(crate) bills: Bills,
    /// The links that pay nothing, each with why.
    pub(crate) idle: Vec<(BillLink, LinkIdle)>,
    /// The payments that the bills name, and others.
    pub(crate) payments: BTreeMap<TransactionId, PaymentRow>,
    /// The items whose matching failed or hasn't been done yet: their open bills are held.
    pub(crate) unmatched: BTreeSet<PlannedItemId>,
    household: Household,
}

impl StoredBills {
    /// Reads them as they are on `day`, in `month`.
    ///
    /// # Errors
    ///
    /// Storage failures. An item or a payment that can't be read stops no other from being given.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        day: Date,
        month: CalendarMonth,
    ) -> Result<Self, LedgerError> {
        let touched = tx.bills_touched().await?;
        let (read, _) = input::read_items(tx, month, &touched).await?;
        let plan = Plan::new(read, day, touched.failing.into_keys().collect());

        let linked = plan.links.iter().map(|link| link.transaction);
        let linked: BTreeSet<TransactionId> = linked.collect();
        let linked: Vec<TransactionId> = linked.difference(&plan.taken).copied().collect();
        let mut rows = payments(tx, BillPaymentScope::These(&linked)).await?;
        // Only an open bill is compared with payments nobody linked, so none older is read.
        let (plan, read, oldest) = apart(move || {
            let bills = Bills::new(&plan.input(&rows));
            let open = bills.iter().filter(|bill| is_open(bill));
            let oldest = open.map(|bill| bill.id.on).min();
            (plan, rows, oldest)
        })
        .await?;
        rows = read;
        if let Some(oldest) = oldest {
            let first = oldest.saturating_sub(Span::new().days(EARLY_DAYS));
            let mut others = payments(tx, BillPaymentScope::Since(first)).await?;
            let known: BTreeSet<TransactionId> = linked.into_iter().collect();
            others.retain(|row| {
                !known.contains(&row.transaction) && !plan.taken.contains(&row.transaction)
            });
            rows.extend(others);
        }
        apart(move || plan.stand(rows)).await
    }

    /// The items read whole, those that are no bill included.
    pub(crate) fn items(&self) -> impl Iterator<Item = &ItemBills> {
        whole(&self.household.read)
    }

    /// Those with a row that can't be read.
    pub(crate) fn unreadable(&self) -> impl Iterator<Item = PlannedItemId> {
        input::failing(&self.household.read)
    }

    /// Every link that can be read, whether or not its item can.
    pub(crate) fn links(&self) -> impl Iterator<Item = &BillPaymentRecord> {
        self.household.read.iter().flat_map(|one| match one {
            ReadItem::Whole(bills) => &bills.records.payments,
            ReadItem::Failing { links, .. } => links,
        })
    }

    /// Every answer that can be read, whether or not there still is a bill on its date.
    pub(crate) fn answers(&self) -> impl Iterator<Item = &BillAnswerRecord> {
        self.household.read.iter().flat_map(|one| match one {
            ReadItem::Whole(bills) => &bills.records.answers,
            ReadItem::Failing { answers, .. } => answers,
        })
    }

    /// Why `bill` isn't among `bills`.
    pub(crate) fn why_no_bill(&self, bill: BillId) -> NoBill {
        why_no_bill(&self.household, bill)
    }
}

fn why_no_bill(household: &Household, bill: BillId) -> NoBill {
    // Every date of an item read whole is there, whether or not it is paused.
    if household.bills.contains(&bill) {
        NoBill::Paused
    } else if household.dates.contains_key(&bill.item) {
        NoBill::DateGone
    } else {
        NoBill::Unreadable
    }
}

pub(crate) fn is_open(bill: &Bill) -> bool {
    matches!(bill.state, BillState::Open | BillState::ToCome)
}

/// The payments of `scope` that count, with every text the bank wrote of them.
async fn payments(
    tx: &mut StoreTx,
    scope: BillPaymentScope<'_>,
) -> Result<Vec<PaymentRow>, LedgerError> {
    let mut rows = tx.payments_for_bills(scope).await?.rows;
    tx.read_record_texts(rows.iter_mut()).await?;
    Ok(rows)
}

/// Does `work` on a thread that may be held up, as years of bills take a while. It goes on when its
/// request goes away, so it holds what its request holds to its end.
async fn apart<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, LedgerError> {
    let of_request = kept();
    let done = tokio::task::spawn_blocking(move || {
        let _held = of_request;
        work()
    });
    // The error's text holds the panic's message, which goes nowhere.
    let done = done.await;
    done.map_err(|_| LedgerError::Internal("the bills can't be worked out"))
}

/// What is stored of every item, before any payment is read.
struct Plan {
    household: Household,
    /// Every link but those of `gone`.
    links: Vec<BillLink>,
    /// coffer's own to dates their items have no more. They count for nothing until the date comes
    /// back, and their payments may be another bill's meanwhile, as for the matching (§7).
    gone: Vec<BillLink>,
    /// The payments whose link can't be read. Nobody knows what they paid, so they are offered for
    /// no bill.
    taken: BTreeSet<TransactionId>,
    unmatched: BTreeSet<PlannedItemId>,
}

impl Plan {
    /// `failing` holds the items whose last matching failed.
    fn new(read: Vec<ReadItem>, day: Date, failing: BTreeSet<PlannedItemId>) -> Self {
        let household = Household::new(read, day);
        let mut unmatched = failing;
        let (mut links, mut gone) = (Vec::new(), Vec::new());
        let mut taken = BTreeSet::new();
        for one in &household.read {
            match one {
                ReadItem::Failing {
                    item,
                    links: own,
                    paying,
                    ..
                } => {
                    links.extend(own.iter().map(BillPaymentRecord::link));
                    taken.extend(paying);
                    unmatched.insert(item.item);
                }
                ReadItem::Whole(bills) => {
                    let own = bills.records.payments.iter().map(BillPaymentRecord::link);
                    let (left, stay): (Vec<_>, Vec<_>) =
                        own.partition(|link| household.is_gone(link));
                    gone.extend(left);
                    links.extend(stay);
                    if bills.awaits_first_matching {
                        unmatched.insert(bills.item.id);
                    }
                }
            }
        }
        Self {
            household,
            links,
            gone,
            taken,
            unmatched,
        }
    }

    fn input(&self, rows: &[PaymentRow]) -> BillsInput {
        let household = &self.household;
        let items = household.read.iter().map(|one| match one {
            ReadItem::Failing { item, .. } => item.clone(),
            ReadItem::Whole(bills) => {
                let item = bills.item.id;
                let mut read = input::bill_item(bills, household.dates[&item].clone());
                read.matching_failed = self.unmatched.contains(&item);
                read
            }
        });
        let of: Vec<&ItemBills> = whole(&household.read).collect();
        BillsInput {
            payments: input::payments(rows.to_vec(), &self.links),
            links: self.links.clone(),
            ..input::without_payments(household.day, items.collect(), &of)
        }
    }

    fn stand(self, rows: Vec<PaymentRow>) -> StoredBills {
        let bills = Bills::new(&self.input(&rows));
        let idle = bills.links_not_counted().iter().map(|one| {
            let why = match one.why {
                WhyNotCounted::DateGone => {
                    LinkIdle::NoBill(why_no_bill(&self.household, one.link.bill))
                }
                why => LinkIdle::Rules(why),
            };
            (one.link, why)
        });
        let gone = self.gone.into_iter();
        let gone = gone.map(|link| (link, LinkIdle::NoBill(NoBill::DateGone)));
        let mut idle: Vec<_> = idle.chain(gone).collect();
        idle.sort_by_key(|(link, _)| (link.bill, link.transaction));
        let rows = rows.into_iter().map(|row| (row.transaction, row));
        StoredBills {
            bills,
            idle,
            payments: rows.collect(),
            unmatched: self.unmatched,
            household: self.household,
        }
    }
}
