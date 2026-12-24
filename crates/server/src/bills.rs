//! Which payment paid which bill, kept up to date with every write (bill matching design §5, §7,
//! `docs/superpowers/specs/2026-12-23-coffer-bill-matching-design.md`).
//!
//! The database notes what each write touches, by triggers no writer can go around, and
//! [`Matcher`] works that off in the same transaction, right before it commits. So a link is never
//! behind what it rests on, and nothing is left to make good after a crash. `input` reads what the
//! domain's rules need, `kept` what a change of plan leaves of bills already paid, and `said` what
//! people said of a payment that is merged or deleted.

mod input;
mod kept;
mod said;

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::bills::{
    BillId, BillLink, BillPayment, DueDate, EARLY_DAYS, LinkBasis, SAME_AMOUNT_DAYS, Weight,
    match_payments,
};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::plan::CalendarMonth;
use coffer_domain::time::Clock;
use coffer_store::{
    BillMatcher, BillPaymentRecord, BillPaymentScope, BillsTouched, ItemBills, LinkMadeBy, Store,
    StoreError, StoreTx,
};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use self::input::ReadItem;
use crate::tasks::{Backoff, pause, supervise};

pub(crate) use self::kept::PlanBefore;
pub(crate) use self::said::SaidOfBills;

/// Who the audit log says made or took back coffer's own links.
const REASON: &str = "system:bills";

/// How often what waits is looked at again: an item whose matching failed, and a payment that was
/// dated after its day.
const LOOK_AGAIN: Duration = Duration::from_mins(5);

/// Matches payments with bills before each commit of the store it is given to.
///
/// It keeps no store: the store keeps it.
pub(crate) struct Matcher {
    clock: Arc<dyn Clock>,
    /// The zone that applies while the household chose none.
    default_zone: TimeZone,
}

impl std::fmt::Debug for Matcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Matcher").finish_non_exhaustive()
    }
}

impl BillMatcher for Matcher {
    fn match_touched<'t>(
        &'t self,
        tx: &'t mut StoreTx,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        Box::pin(self.match_or_note(tx))
    }
}

impl Matcher {
    pub(crate) fn new(clock: Arc<dyn Clock>, default_zone: TimeZone) -> Self {
        Self {
            clock,
            default_zone,
        }
    }

    /// Matches what is noted, or changes no link. An error only when half a matching can't be
    /// taken back: that must not be committed.
    async fn match_or_note(&self, tx: &mut StoreTx) -> Result<(), StoreError> {
        let now = self.clock.now();
        let begun = match tx.bills_touched().await {
            Ok(touched) => tx.begin_bill_matching().await.map(|()| touched),
            Err(error) => Err(error),
        };
        let touched = match begun {
            Ok(touched) => touched,
            Err(error) => {
                // Nothing was written, and all stays noted for the next write or the job.
                tracing::error!(?error, "what a write touched of the bills stays unmatched");
                return Ok(());
            }
        };
        let matched = match self.match_noted(tx, now, &touched).await {
            Ok(()) => tx.keep_bill_matching().await,
            Err(error) => Err(error),
        };
        let Err(error) = matched else {
            return Ok(());
        };
        tx.undo_bill_matching().await?;
        tracing::error!(
            ?error,
            "matching payments with bills failed; trying again later"
        );
        if error.is_database_fault() {
            // That says nothing of any item. All stays noted as it was.
            return Ok(());
        }
        let items = touched.items.iter();
        let failing = items.map(|item| (*item, now)).collect();
        if let Err(error) = tx.bills_fail(&failing).await {
            tracing::error!(?error, "since when bills stay unmatched isn't noted");
        }
        Ok(())
    }

    async fn match_noted(
        &self,
        tx: &mut StoreTx,
        now: Timestamp,
        touched: &BillsTouched,
    ) -> Result<(), StoreError> {
        let chosen = tx.household_zone().await?;
        let zone = chosen.map_or_else(|| self.default_zone.clone(), |zone| zone.zone().clone());
        let day = now.to_zoned_datetime(zone).date();
        let month = CalendarMonth::of(day).map_err(|_| StoreError::Invalid("no such month"))?;
        let household = Household::new(input::read_items(tx, month).await?, day);
        household.match_touched(tx, now, touched).await?;
        let failing = input::failing(&household.read);
        let failing: BTreeMap<PlannedItemId, Timestamp> = failing
            .map(|item| (item, touched.failing.get(&item).copied().unwrap_or(now)))
            .collect();
        tx.bills_matched(day, &failing).await
    }
}

/// Every item of the plan that may be a bill, on one day.
struct Household {
    day: Date,
    read: Vec<ReadItem>,
    /// The bills of each item read whole, whether or not it is paused.
    dates: BTreeMap<PlannedItemId, Vec<DueDate>>,
}

impl Household {
    fn new(read: Vec<ReadItem>, day: Date) -> Self {
        let dates = whole(&read).map(|bills| {
            let dates = input::planned_dates(bills, input::last_day(bills, day));
            (bills.item.id, input::at_kept_amounts(bills, dates))
        });
        let dates = dates.collect();
        Self { day, read, dates }
    }

    /// The items coffer may link payments to.
    fn matched(&self) -> impl Iterator<Item = &ItemBills> {
        whole(&self.read).filter(|bills| !bills.awaits_first_matching && bills.item.active)
    }

    /// From which day on a payment may be judged otherwise than before: those the bills of the
    /// touched items are compared with. `None` when only payments were touched that have no link:
    /// nothing else changes for the others.
    async fn since(
        &self,
        tx: &mut StoreTx,
        touched: &BillsTouched,
    ) -> Result<Option<Date>, StoreError> {
        let is_linked_one = tx.is_linked_one_touched().await?;
        if touched.items.is_empty() && !is_linked_one {
            return Ok(None);
        }
        // An item that can't be read, or a link that counts no more, says nothing of its days.
        let mut failing = input::failing(&self.read);
        let all = is_linked_one || failing.any(|item| touched.items.contains(&item));
        let of = whole(&self.read).filter(|one| all || touched.items.contains(&one.item.id));
        let first = of.map(|bills| bills.item.owed_from).min();
        Ok(first.map(|day| day.saturating_sub(Span::new().days(SAME_AMOUNT_DAYS))))
    }

    /// Those payments of `scope` without a link that a confirmed name fits or whose amount is a
    /// bill's. No other can be linked, and most purchases are neither.
    async fn may_pay(
        &self,
        tx: &mut StoreTx,
        scope: BillPaymentScope<'_>,
    ) -> Result<BTreeSet<TransactionId>, StoreError> {
        let of = self.matched();
        let names: Vec<_> = of
            .flat_map(|one| input::confirmed(&one.records.names))
            .collect();
        let dates = self.matched().flat_map(|one| &self.dates[&one.item.id]);
        let amounts: BTreeSet<i64> = dates.map(|due| due.amount().minor_units).collect();
        if amounts.is_empty() && names.is_empty() {
            return Ok(BTreeSet::new());
        }
        // Every word of a name has to be there, so one tells most payments apart.
        let longest = names
            .iter()
            .filter_map(|name| name.words().max_by_key(|word| word.len()));
        let longest = longest.collect();
        let payments = tx.unlinked_payments(scope, &amounts, &longest).await?;
        let may = payments.iter().filter(|one| {
            amounts.contains(&one.amount_minor) || {
                let words = input::words(one.payee.as_deref(), &one.description);
                names.iter().any(|name| name.fits(&words))
            }
        });
        Ok(may.map(|one| one.transaction).collect())
    }

    /// Brings coffer's own links to what the domain's rules say, and touches no other.
    ///
    /// A payment that none of the writes touched was judged before, so only what they changed can
    /// change its answer. That bounds what is read, and so how long the write lock is held.
    async fn match_touched(
        &self,
        tx: &mut StoreTx,
        now: Timestamp,
        touched: &BillsTouched,
    ) -> Result<(), StoreError> {
        let changed = tx.links_to_judge_again().await?;
        let mut kept = Vec::new();
        let mut judged = Vec::new();
        let mut unreadable = BTreeSet::new();
        for one in &self.read {
            match one {
                ReadItem::Failing { links, paying, .. } => {
                    kept.extend(links);
                    unreadable.extend(paying);
                }
                ReadItem::Whole(bills) => {
                    let links = bills.records.payments.iter().map(BillPaymentRecord::link);
                    let (again, stay): (Vec<_>, Vec<_>) =
                        links.partition(|link| self.is_judged_again(bills, link, &changed));
                    judged.extend(again);
                    kept.extend(stay);
                }
            }
        }
        let since = self.since(tx, touched).await?;
        let mut may = self.may_pay(tx, BillPaymentScope::Touched).await?;
        if let Some(since) = since {
            may.extend(self.may_pay(tx, BillPaymentScope::Since(since)).await?);
        }
        may.extend(judged.iter().map(|link| link.transaction));
        if may.is_empty() {
            return Ok(());
        }
        may.extend(kept.iter().map(|link| link.transaction));

        let of: Vec<&ItemBills> = whole(&self.read).collect();
        let items = self.read.iter().map(|one| match one {
            ReadItem::Failing { item, .. } => item.clone(),
            ReadItem::Whole(bills) => input::bill_item(bills, self.dates[&bills.item.id].clone()),
        });
        let mut input = input::without_payments(self.day, items.collect(), &of);
        input.payments = read_payments(tx, &may, &kept, &unreadable).await?;
        input.links = kept;
        let mut made = Vec::new();
        let mut since = since.unwrap_or(Date::MAX);
        loop {
            let new = match_payments(&input);
            // Under names, a bill that is paid can leave one bill to a payment that had none: to
            // one from its first days on.
            let by_name = new.iter().filter(|link| link.basis == LinkBasis::Name);
            let oldest = by_name.map(|link| link.bill.on).min();
            made.extend(&new);
            input.links.extend(new);
            let Some(from) = oldest.map(|on| on.saturating_sub(Span::new().days(EARLY_DAYS)))
            else {
                break;
            };
            if from >= since {
                break;
            }
            since = from;
            let mut more = self.may_pay(tx, BillPaymentScope::Since(from)).await?;
            more.retain(|payment| !may.contains(payment));
            if more.is_empty() {
                break;
            }
            let read = read_payments(tx, &more, &[], &unreadable).await?;
            input.payments.extend(read);
            may.extend(more);
        }
        write(tx, now, judged, made).await
    }

    /// Whether what coffer's own `link` rests on changed, or its bill is gone from the plan. While
    /// its item is paused it stays, and is judged once the item is taken up again.
    fn is_judged_again(
        &self,
        bills: &ItemBills,
        link: &BillLink,
        changed: &BTreeSet<(TransactionId, BillId)>,
    ) -> bool {
        let on = link.bill.on;
        let is_gone = || {
            let mut dates = self.dates[&bills.item.id].iter();
            on >= bills.item.owed_from && !dates.any(|due| due.on() == on)
        };
        link.basis.weight() == Weight::Coffer
            && bills.item.active
            && !bills.awaits_first_matching
            && (changed.contains(&(link.transaction, link.bill)) || is_gone())
    }
}

fn whole(read: &[ReadItem]) -> impl Iterator<Item = &ItemBills> {
    read.iter().filter_map(|one| match one {
        ReadItem::Whole(bills) => Some(&**bills),
        ReadItem::Failing { .. } => None,
    })
}

/// These payments as the rules read them, but for those `unreadable` links may take.
async fn read_payments(
    tx: &mut StoreTx,
    these: &BTreeSet<TransactionId>,
    links: &[BillLink],
    unreadable: &BTreeSet<TransactionId>,
) -> Result<Vec<BillPayment>, StoreError> {
    let these: Vec<TransactionId> = these.difference(unreadable).copied().collect();
    let rows = tx
        .payments_for_bills(BillPaymentScope::These(&these))
        .await?;
    Ok(input::payments(rows, links))
}

/// Writes the links `made`, and takes back those `judged` again that aren't among them.
async fn write(
    tx: &mut StoreTx,
    now: Timestamp,
    judged: Vec<BillLink>,
    made: Vec<BillLink>,
) -> Result<(), StoreError> {
    let mut made: BTreeMap<_, _> = made
        .into_iter()
        .map(|link| ((link.transaction, link.bill), link))
        .collect();
    for old in judged {
        let key = (old.transaction, old.bill);
        if made.get(&key) == Some(&old) {
            made.remove(&key);
            tx.judge_link_again(&old, false).await?;
            continue;
        }
        tx.delete_bill_payment(old.transaction, old.bill).await?;
        audit(tx, now, "bill.unlink", &old).await?;
    }
    for link in made.values() {
        let made_by = match link.basis {
            LinkBasis::Name => LinkMadeBy::Name,
            LinkBasis::Exact => LinkMadeBy::Exact,
            LinkBasis::Member | LinkBasis::Agent => {
                return Err(StoreError::Invalid("only a person makes a person's link"));
            }
        };
        let record = BillPaymentRecord {
            transaction: link.transaction,
            bill: link.bill,
            amount_minor: link.amount_minor,
            made_by,
            created_at: now,
        };
        tx.put_bill_payment(&record).await?;
        audit(tx, now, "bill.link", link).await?;
    }
    Ok(())
}

async fn audit(
    tx: &mut StoreTx,
    now: Timestamp,
    action: &str,
    link: &BillLink,
) -> Result<(), StoreError> {
    let changes = AuditChanges::new()
        .set("item", link.bill.item)
        .set("due_on", link.bill.on)
        .set("amount_minor", link.amount_minor)
        .set("basis", link.basis.as_str());
    let entry = AuditEntry {
        actor: AuditActor::System {
            reason: REASON.to_owned(),
        },
        action: action.to_owned(),
        entity_type: "transaction".to_owned(),
        entity_id: link.transaction.to_string(),
        changes,
    };
    tx.append_audit(now, &entry).await?;
    Ok(())
}

/// Looks again, at once and every few minutes, at what the matching left waiting in `store`,
/// until `shutdown` resolves.
pub(crate) fn spawn(
    store: Store,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(supervise("bill matching", stopped.clone(), move |_| {
            look_again_until(store.clone(), stopped.clone())
        }));
        shutdown.await;
        let _ = stop.send(true);
        if let Err(err) = task.await {
            tracing::error!(
                panicked = err.is_panic(),
                "the bill matching job ended abnormally"
            );
        }
    })
}

async fn look_again_until(store: Store, mut stop: watch::Receiver<bool>) {
    let mut backoff = Backoff::default();
    loop {
        let delay = match look_again(&store).await {
            Ok(()) => {
                backoff.reset();
                LOOK_AGAIN
            }
            Err(error) => {
                tracing::error!(
                    ?error,
                    "looking again at unmatched bills failed; trying again"
                );
                backoff.next()
            }
        };
        if !pause(&mut stop, delay).await {
            return;
        }
    }
}

/// Matches what waits in `store`, in a transaction of its own. Takes no lock when nothing does.
///
/// # Errors
///
/// Storage failures.
pub async fn look_again(store: &Store) -> Result<(), StoreError> {
    if !store.bills_wait().await? {
        return Ok(());
    }
    let mut tx = store.begin().await?;
    tx.wake_waiting_bills().await?;
    tx.commit().await
}
