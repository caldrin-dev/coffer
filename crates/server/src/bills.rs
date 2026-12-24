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
use coffer_domain::bills::match_payments;
use coffer_domain::bills::{BillId, BillLink, DueDate, EARLY_DAYS, LinkBasis, Weight};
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
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 't>> {
        Box::pin(async move {
            // The write itself goes on. When even noting the failure fails, so will the commit, or
            // the note stays as it was and the next write tries again.
            if let Err(error) = self.match_or_note(tx).await {
                tracing::error!(?error, "what a write touched of the bills stays unmatched");
            }
        })
    }
}

impl Matcher {
    pub(crate) fn new(clock: Arc<dyn Clock>, default_zone: TimeZone) -> Self {
        Self {
            clock,
            default_zone,
        }
    }

    /// Matches what is noted, or changes no link and notes since when that fails.
    async fn match_or_note(&self, tx: &mut StoreTx) -> Result<(), StoreError> {
        let now = self.clock.now();
        let touched = tx.bills_touched().await?;
        tx.begin_bill_matching().await?;
        match self.match_noted(tx, now, &touched).await {
            Ok(()) => tx.keep_bill_matching().await,
            Err(error) => {
                tracing::error!(
                    ?error,
                    "matching payments with bills failed; trying again later"
                );
                tx.undo_bill_matching().await?;
                let items = touched.items.iter();
                let failing = items.map(|item| (*item, now)).collect();
                tx.bills_fail(&failing).await
            }
        }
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
        let may_change = !touched.items.is_empty()
            || tx.is_linked_one_touched().await?
            || household.may_be_paid_by_touched(tx).await?;
        if may_change {
            household.match_all(tx, now).await?;
        }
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

    /// The amounts a payment without a name is looked at for: `None` when any item has a name, as
    /// a named payment may have any amount.
    fn amounts(&self) -> Option<BTreeSet<i64>> {
        let is_named = self.read.iter().any(|one| match one {
            ReadItem::Whole(bills) => !bills.records.names.is_empty(),
            ReadItem::Failing(item, _) => !item.names.is_empty(),
        });
        let dates = self.dates.values().flatten();
        (!is_named).then(|| dates.map(|due| due.amount().minor_units).collect())
    }

    /// Whether a payment that was touched, none of which is linked, may be linked by its name or
    /// its amount. Most purchases can't, and then nothing else changes either.
    async fn may_be_paid_by_touched(&self, tx: &mut StoreTx) -> Result<bool, StoreError> {
        if self.read.is_empty() {
            return Ok(false);
        }
        let amounts = self.amounts();
        let scope = BillPaymentScope::Touched;
        let payments = tx.payments_for_bills(scope, amounts.as_ref()).await?;
        if amounts.is_some() {
            return Ok(!payments.is_empty());
        }
        let due = self.dates.values().flatten().map(DueDate::amount);
        let due: BTreeSet<_> = due.map(|one| (one.currency, one.minor_units)).collect();
        let names = |one: &ReadItem| match one {
            ReadItem::Whole(bills) => {
                let names = bills.records.names.iter();
                names.map(|one| one.name.clone()).collect()
            }
            ReadItem::Failing(item, _) => item.names.clone(),
        };
        let names: Vec<_> = self.read.iter().flat_map(names).collect();
        Ok(payments.iter().any(|row| {
            let words = input::words(row);
            due.contains(&(row.amount.currency, row.amount.minor_units))
                || names.iter().any(|name| name.fits(&words))
        }))
    }

    /// Brings coffer's own links to what the domain's rules say, and touches no other.
    async fn match_all(&self, tx: &mut StoreTx, now: Timestamp) -> Result<(), StoreError> {
        let changed = tx.links_to_judge_again().await?;
        let mut kept = Vec::new();
        let mut judged = Vec::new();
        for one in &self.read {
            match one {
                ReadItem::Failing(_, links) => kept.extend(links),
                ReadItem::Whole(bills) => {
                    let links = bills.records.payments.iter().map(BillPaymentRecord::link);
                    let (again, stay): (Vec<_>, Vec<_>) =
                        links.partition(|link| self.is_judged_again(bills, link, &changed));
                    judged.extend(again);
                    kept.extend(stay);
                }
            }
        }
        let of: Vec<&ItemBills> = whole(&self.read).collect();
        let items = self.read.iter().map(|one| match one {
            ReadItem::Failing(item, _) => item.clone(),
            ReadItem::Whole(bills) => input::bill_item(bills, self.dates[&bills.item.id].clone()),
        });
        let mut input = input::without_payments(self.day, items.collect(), &of);
        let owed_from = of.iter().map(|bills| bills.item.owed_from).min();
        let since = owed_from.unwrap_or(self.day);
        let since = since.saturating_sub(Span::new().days(EARLY_DAYS));
        let scope = BillPaymentScope::Since(since);
        let rows = tx
            .payments_for_bills(scope, self.amounts().as_ref())
            .await?;
        input.payments = input::payments(rows, &kept);
        input.links = kept;
        let made = match_payments(&input);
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
            && (changed.contains(&(link.transaction, link.bill)) || is_gone())
    }
}

fn whole(read: &[ReadItem]) -> impl Iterator<Item = &ItemBills> {
    read.iter().filter_map(|one| match one {
        ReadItem::Whole(bills) => Some(&**bills),
        ReadItem::Failing(..) => None,
    })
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
