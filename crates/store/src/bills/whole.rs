//! The bills of which a member said that what was paid was all of it, over the writes of an agent
//! (bill matching design §6). [`Store::begin_for`](crate::Store::begin_for) has them read before an
//! agent writes anything, and [`StoreTx::commit`] has them compared once its payments are matched.
//! Whether a bill is paid is the matcher's to say, as only the domain's rules know.
//!
//! Most writes of an agent touch no bill, so two things keep them cheap. What the triggers of
//! migration 0052 noted says which items a write reached, and only those are read again. And how
//! the bills stand is kept in memory with the number of changes it was read at: every commit that
//! changes a row moves that number, so while it stands, so do they.
//!
//! Both rest on the links: a bill is paid by what is linked to it, so a payment without a link can
//! change nothing but by getting one, which is noted. While an item is paused nothing links its
//! payments, so neither holds for it. As long as the item of such a bill is paused, nothing is kept
//! in memory, and its bills are compared after every write.
//!
//! In such a transaction the matching may not fail and go on (`StoreTx::must_match_bills`): nobody
//! could say then how the bills stand.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use coffer_domain::bills::{BillId, BillSaid};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::time::IanaZone;
use jiff::civil::Date;

use super::owing::Reaching;
use crate::changes::{read_changes, rows_changed};
use crate::convert::parsed_opt;
use crate::{Store, StoreError, StoreTx};

/// A bill of which a member said that what was paid was all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeBill {
    pub bill: BillId,
    /// The payments that pay it. With none it is open, whatever was said of it.
    pub paid_by: Vec<TransactionId>,
}

/// What an agent's write may not do to a bill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillHarm {
    /// Open one that a member closed.
    Opens,
    /// Leave one closed, or owed less, beyond what payments paid, where no list shows it.
    OwesLess {
        /// Whether a member linked a payment to it or answered for it.
        is_a_members: bool,
    },
}

/// Bills that an agent's write would leave as no agent may.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedBills {
    pub harm: BillHarm,
    /// As they were before the write: never none.
    pub bills: Vec<WholeBill>,
    /// Whether the agent reads every account, and so may be told which bills these are.
    pub may_be_named: bool,
}

impl OpenedBills {
    /// Whether `transaction` pays one of them.
    #[must_use]
    pub fn are_paid_by(&self, transaction: TransactionId) -> bool {
        let mut bills = self.bills.iter();
        bills.any(|one| one.paid_by.contains(&transaction))
    }
}

/// How every such bill stood at one moment.
#[derive(Debug, Clone)]
struct Known {
    /// The household's number of changes then.
    number: i64,
    /// The household's day it was read for: a payment dated later pays nothing yet.
    day: Date,
    bills: Arc<[WholeBill]>,
}

/// What was read last, shared by every clone of a [`Store`](crate::Store).
#[derive(Debug, Clone, Default)]
pub(crate) struct LastKnown(Arc<Mutex<Option<Known>>>);

impl LastKnown {
    fn at(&self, number: i64, day: Date) -> Option<Known> {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let known = known.as_ref();
        known
            .filter(|one| one.number == number && one.day == day)
            .cloned()
    }

    fn keep(&self, known: Known) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(known);
    }
}

/// The agent a transaction is for, and the bills members had closed as it began.
#[derive(Debug)]
pub(crate) struct BeforeAgent {
    actor: Actor,
    /// The household's zone then, which the transaction may change.
    zone: Option<IanaZone>,
    known: Known,
    last: LastKnown,
    /// The items and the payments that the transaction touched so far, the matching included, and
    /// the items that were paused as it began.
    items: BTreeSet<PlannedItemId>,
    payments: BTreeSet<TransactionId>,
}

/// How the bills stand once a transaction is committed, if it left them all alone.
#[derive(Debug)]
pub(crate) struct Unmoved(Known, LastKnown);

impl Unmoved {
    /// Only for a transaction that is committed: until then its number is nobody's.
    pub(crate) fn keep(self) {
        self.1.keep(self.0);
    }
}

impl Store {
    /// Whether the commit may refuse an agent a change of `payments`. It can open a bill of which a
    /// member said themselves that what was paid was all of it: one of them is linked to such a
    /// bill, or the item of one is paused, as nothing links a payment to it that came since. Or it
    /// can leave a bill owed less: one of them is linked to a bill that is paid at another amount
    /// than is planned now, or to an item of which an agent closed a bill.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn may_pay_whole_bills(
        &self,
        payments: &BTreeSet<TransactionId>,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM json_each(?1) AS one \
             CROSS JOIN bill_payments AS link ON link.transaction_id = one.value \
             JOIN bill_answers AS answer ON answer.item_id = link.item_id \
             AND answer.due_on = link.due_on \
             WHERE answer.said = ?2 AND answer.said_by_agent IS NULL) \
             OR EXISTS (SELECT 1 FROM bill_answers AS answer \
             JOIN planned_items AS item ON item.id = answer.item_id AND item.active = 0 \
             WHERE answer.said = ?2 AND answer.said_by_agent IS NULL) \
             OR EXISTS (SELECT 1 FROM json_each(?1) AS one \
             CROSS JOIN bill_payments AS link ON link.transaction_id = one.value \
             WHERE EXISTS (SELECT 1 FROM bill_amounts AS kept \
             WHERE kept.item_id = link.item_id AND kept.due_on = link.due_on) \
             OR EXISTS (SELECT 1 FROM bill_item_answers AS said \
             WHERE said.item_id = link.item_id AND said.said_by_agent NOTNULL) \
             OR EXISTS (SELECT 1 FROM bill_answers AS answer \
             WHERE answer.item_id = link.item_id AND answer.said_by_agent NOTNULL))",
        )
        .bind(list(payments))
        .bind(BillSaid::PaidInFull.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(StoreError::from_sqlx)
    }
}

impl StoreTx {
    /// Whether [`Self::commit`] would take what this transaction wrote, and then writes none of it.
    ///
    /// # Errors
    ///
    /// What [`Self::commit`] would refuse it with; backend failures.
    pub async fn try_out(mut self) -> Result<(), StoreError> {
        self.match_bills().await?;
        Box::pin(self.check_whole_bills()).await?;
        // Dropped, it is rolled back.
        Ok(())
    }

    /// The bills of which a member said themselves that what was paid was all of it, by item and
    /// then date. One that can't be read is left out: its item can't be matched either.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn bills_said_whole(&mut self) -> Result<Vec<BillId>, StoreError> {
        let rows = sqlx::query(
            "SELECT item_id, due_on FROM bill_answers \
             WHERE said = ? AND said_by_agent IS NULL ORDER BY item_id, due_on",
        )
        .bind(BillSaid::PaidInFull.as_str())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(rows
            .iter()
            .filter_map(|row| super::bill(row).ok())
            .collect())
    }

    /// `items`, those that one of `payments` is linked to, and those that share a payment with one
    /// of `items`: what a payment pays of one bill rests on its other links.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn items_beside(
        &mut self,
        items: &BTreeSet<PlannedItemId>,
        payments: &BTreeSet<TransactionId>,
    ) -> Result<BTreeSet<PlannedItemId>, StoreError> {
        let rows = sqlx::query(
            "WITH paying AS (SELECT value AS id FROM json_each(?2) UNION \
             SELECT transaction_id FROM bill_payments \
             WHERE item_id IN (SELECT value FROM json_each(?1))) \
             SELECT DISTINCT item_id FROM bill_payments \
             WHERE transaction_id IN (SELECT id FROM paying)",
        )
        .bind(list(items))
        .bind(list(payments))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut beside = items.clone();
        for row in &rows {
            beside.extend(parsed_opt::<PlannedItemId>(row, "item_id").ok().flatten());
        }
        Ok(beside)
    }

    /// Notes how the bills that members closed stand before `actor`, an agent, writes anything.
    pub(crate) async fn note_whole_bills(
        &mut self,
        actor: Actor,
        last: LastKnown,
    ) -> Result<(), StoreError> {
        self.reaching = Some(Reaching::of(actor));
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(());
        };
        let Some(paused) = self.paused_with_whole_bills().await? else {
            return Ok(());
        };
        self.must_match_bills = true;
        // What somebody else's write left to be matched is worked off first: a bill that opens by
        // that wasn't opened by this agent.
        self.match_bills().await?;
        let is_as_committed = rows_changed(&mut self.tx).await? == self.changed_before;
        let changes = read_changes(&mut *self.tx).await?;
        let (number, day) = (changes.number, matcher.day(changes.timezone.as_ref()));
        // Until the commit nobody else has what was just matched.
        let may_be_kept = is_as_committed && paused.is_empty();
        let known = match last.at(number, day) {
            Some(known) if may_be_kept => known,
            _ => {
                let bills = matcher.whole_bills(self, day).await?.into();
                let known = Known { number, day, bills };
                if may_be_kept {
                    last.keep(known.clone());
                }
                known
            }
        };
        // Nor did this agent do what was matched so far, or tried out.
        self.reaching = Some(Reaching::of(actor));
        self.before_agent = Some(BeforeAgent {
            actor,
            zone: changes.timezone,
            known,
            last,
            items: paused,
            payments: BTreeSet::new(),
        });
        Ok(())
    }

    /// The items paused now of the bills of which a member said that what was paid was all of it.
    /// `None` while there is no such bill of any item.
    async fn paused_with_whole_bills(
        &mut self,
    ) -> Result<Option<BTreeSet<PlannedItemId>>, StoreError> {
        let rows = sqlx::query(
            "SELECT DISTINCT iif(item.active, NULL, item.id) AS paused FROM bill_answers AS answer \
             JOIN planned_items AS item ON item.id = answer.item_id \
             WHERE answer.said = ? AND answer.said_by_agent IS NULL",
        )
        .bind(BillSaid::PaidInFull.as_str())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        if rows.is_empty() {
            return Ok(None);
        }
        // An item whose id can't be read has no bill that can be.
        let paused = rows.iter().map(|row| parsed_opt(row, "paused").ok());
        Ok(Some(paused.flatten().flatten().collect()))
    }

    /// Whether a matching that fails ends this transaction, instead of leaving what it was about for
    /// later: an agent's, while there are bills that members closed.
    #[must_use]
    pub fn must_match_bills(&self) -> bool {
        self.must_match_bills
    }

    /// Notes for [`Self::check_whole_bills`] what is to be matched now, before the matching takes it
    /// off its own note. Asked again once it wrote its links, which are noted as any other.
    pub(super) async fn note_reached(&mut self) -> Result<(), StoreError> {
        if self.before_agent.is_none() && self.reaching.is_none() {
            return Ok(());
        }
        let rows =
            sqlx::query("SELECT item_id, transaction_id FROM bills_to_match WHERE waits = 0")
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        for row in &rows {
            // What has an id that can't be read is matched with nothing.
            let item = parsed_opt::<PlannedItemId>(row, "item_id").ok().flatten();
            let payment = parsed_opt::<TransactionId>(row, "transaction_id");
            let payment = payment.ok().flatten();
            if let Some(before) = &mut self.before_agent {
                before.items.extend(item);
                before.payments.extend(payment);
            }
            if let Some(reaching) = &mut self.reaching {
                reaching.note(item, payment);
            }
        }
        Ok(())
    }

    /// Refuses an agent's write that opens a bill a member closed, or that leaves one owed less than
    /// it was, unseen. Asked once nothing more is written but the number of changes.
    pub(crate) async fn check_whole_bills(&mut self) -> Result<Option<Unmoved>, StoreError> {
        // Taken, so that what is tried out below is nobody's write.
        let reaching = self.reaching.take();
        self.check_what_is_owed(reaching).await?;
        let Some(mut before) = self.before_agent.take() else {
            return Ok(None);
        };
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(None);
        };
        // Another zone may put today before a payment, which pays nothing until its day comes.
        let zone = read_changes(&mut *self.tx).await?.timezone;
        let is_same_zone = zone == before.zone;
        let day = if is_same_zone {
            before.known.day
        } else {
            matcher.day(zone.as_ref())
        };
        if day != before.known.day {
            let every = before.known.bills.iter().map(|one| one.bill.item);
            before.items.extend(every);
        }
        let gone = self.items_gone(&before.known).await?;
        before.items.extend(gone);
        let items = self.items_beside(&before.items, &before.payments).await?;
        if !items.is_empty() {
            let bills = before.known.bills.iter();
            let bills = bills.filter(|one| items.contains(&one.bill.item));
            let bills: Vec<WholeBill> = bills.cloned().collect();
            if bills.iter().any(|one| !one.paid_by.is_empty()) {
                let kept = matcher.keep_whole(self, &before.actor, day, &bills);
                kept.await?;
            }
            // They may stand otherwise now, so the next one reads them.
            return Ok(None);
        }
        let is_changed = rows_changed(&mut self.tx).await? != self.changed_before;
        before.known.number += i64::from(is_changed);
        Ok(Some(Unmoved(before.known, before.last)))
    }

    /// The items of the bills `known` that are deleted. The answers and links go with an item, and
    /// nothing is noted of it.
    async fn items_gone(&mut self, known: &Known) -> Result<Vec<PlannedItemId>, StoreError> {
        let items: BTreeSet<_> = known.bills.iter().map(|one| one.bill.item).collect();
        let rows = sqlx::query(
            "SELECT value AS id FROM json_each(?) \
             WHERE NOT EXISTS (SELECT 1 FROM planned_items WHERE planned_items.id = value)",
        )
        .bind(list(&items))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let ids = rows.iter().map(|row| parsed_opt(row, "id"));
        let ids: Vec<Option<PlannedItemId>> = ids.collect::<Result<_, _>>()?;
        Ok(ids.into_iter().flatten().collect())
    }
}

/// `ids` as the JSON that `json_each` reads. An id is a UUID, which needs no escaping.
pub(super) fn list<T: std::fmt::Display>(ids: &BTreeSet<T>) -> String {
    let ids: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
    format!("[{}]", ids.join(","))
}
