//! What becomes of the orders of purchases when these merge, or when a bank record leaves one for
//! another (order links design §2), and how the audit log says a list changed. A change here is audited beside what caused it, with an order
//! as a token reads it: of an unchecked address, its site alone.

use std::collections::HashSet;

use coffer_domain::audit::{AuditActor, AuditChanges};
use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::orders::{Entry, EntryMark, MergeError, Merged, SetBy, merge};
use coffer_store::{
    Attached, MoveEnd, OrderRow, OrdersMoved, StoreError, StoreTx, StoredOrders, TransactionRecord,
};
use jiff::Timestamp;

use super::record_audit;

/// `entries` as the audit log says them, each order once. A person's decision that there is none
/// reads "none".
fn texts(entries: &[Entry<OrderRow>]) -> Option<String> {
    let mut seen = HashSet::new();
    let once = entries.iter().filter(|entry| seen.insert(&entry.order));
    let texts: Vec<String> = once
        .map(|entry| match (&entry.order, entry.row.mark) {
            (None, _) => "none".to_owned(),
            (Some(order), mark) => order.token_text(mark.unwrap_or(EntryMark([0; 6]))),
        })
        .collect();
    (!texts.is_empty()).then(|| texts.join(","))
}

fn decided_by(list: &StoredOrders) -> &'static str {
    match list.set_by {
        SetBy::Person => "member",
        SetBy::Token => "agent",
    }
}

/// Records in `changes` the list that goes with its purchase.
fn unset(list: &StoredOrders, changes: AuditChanges) -> AuditChanges {
    changes
        .unset("orders", texts(&list.entries))
        .unset("orders_by", decided_by(list))
}

/// Records in `changes` the orders `one`, about to be deleted, goes with. It reads them only if
/// there are any.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn unset_orders(
    tx: &mut StoreTx,
    one: &TransactionRecord,
    changes: AuditChanges,
) -> Result<AuditChanges, StoreError> {
    if one.orders.is_none() {
        return Ok(changes);
    }
    let list = tx.orders_of(&[one.id]).await?.remove(&one.id);
    Ok(match list {
        Some(list) => unset(&list, changes),
        None => changes,
    })
}

/// The lists of two purchases about to merge, and what the one kept gets.
#[derive(Default)]
pub(crate) struct MergedOrders {
    kept: Option<StoredOrders>,
    gone: Option<StoredOrders>,
    /// `None` when neither has any, as nearly always.
    merged: Option<Merged<OrderRow>>,
}

impl MergedOrders {
    /// What `kept` gets when `gone` is merged into it, changing nothing. `merger` asks for it, and
    /// `discard` says that they agreed to lose what the one gone has of its own. Without orders it
    /// reads nothing.
    ///
    /// # Errors
    ///
    /// Storage failures; inside, why the two lists can't be one.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        kept: &TransactionRecord,
        gone: &TransactionRecord,
        merger: SetBy,
        discard: bool,
    ) -> Result<Result<Self, MergeError>, StoreError> {
        if kept.orders.is_none() && gone.orders.is_none() {
            return Ok(Ok(Self::default()));
        }
        let mut lists = tx.orders_of(&[kept.id, gone.id]).await?;
        let (kept, gone) = (lists.remove(&kept.id), lists.remove(&gone.id));
        let one = merge(kept.clone(), gone.clone(), merger, discard);
        Ok(one.map(|merged| Self {
            kept,
            gone,
            merged: Some(merged),
        }))
    }

    /// Records in `changes`, those of the one gone, the list it had.
    pub(crate) fn unset(&self, changes: AuditChanges) -> AuditChanges {
        match &self.gone {
            Some(list) => unset(list, changes),
            None => changes,
        }
    }

    /// Carries the orders to `kept`, before `gone` is deleted, and records in `changes` what its
    /// list became. `noted` are the records the two showed (see [`StoreTx::carry_orders`]).
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn carry(
        self,
        tx: &mut StoreTx,
        (kept, gone): (TransactionId, TransactionId),
        noted: [Option<SourceRecordId>; 2],
        changes: AuditChanges,
    ) -> Result<AuditChanges, StoreError> {
        let Some(merged) = self.merged else {
            return Ok(changes);
        };
        tx.carry_orders(kept, gone, &merged.went, noted).await?;
        Ok(list_changed(
            self.kept.as_ref(),
            merged.list.as_ref(),
            changes,
        ))
    }

    /// Whether the merge gives up what a person said of the one gone's orders for what a person
    /// said of the one kept's: only a list a person agreed to discard.
    pub(crate) fn discards_a_persons(&self) -> bool {
        let persons = |list: &&StoredOrders| list.set_by == SetBy::Person;
        let kept = self.kept.as_ref().filter(persons);
        let gone = self.gone.as_ref().filter(persons);
        kept.zip(gone)
            .is_some_and(|(kept, gone)| kept.orders() != gone.orders())
    }
}

/// Records in `changes` what a purchase's list was and became, and whose, where they differ.
pub(crate) fn list_changed(
    before: Option<&StoredOrders>,
    after: Option<&StoredOrders>,
    mut changes: AuditChanges,
) -> AuditChanges {
    let said = |list: Option<&StoredOrders>| {
        (
            list.and_then(|list| texts(&list.entries)),
            list.map(decided_by),
        )
    };
    let (before, before_by) = said(before);
    let (after, after_by) = said(after);
    if before != after {
        changes = changes.change("orders", before, after);
    }
    if before_by != after_by {
        changes = changes.change("orders_by", before_by, after_by);
    }
    changes
}

/// Puts `source` in `transaction`, and with it the orders that came with it: the one way a record
/// moves to another purchase. Both purchases say in the audit log what became of the orders,
/// which are returned if there were any.
///
/// # Errors
///
/// Storage failures, including a record or a transaction that does not exist.
pub(crate) async fn attach_source(
    tx: &mut StoreTx,
    now: Timestamp,
    by: &AuditActor,
    source: SourceRecordId,
    transaction: TransactionId,
) -> Result<Option<OrdersMoved>, StoreError> {
    let Attached { orders } = tx.attach_source(source, transaction).await?;
    let Some(moved) = orders else {
        return Ok(None);
    };
    let of_source = AuditChanges::new().set("source", source);
    match &moved.end {
        MoveEnd::Stayed => {
            let stayed = of_source.set("orders", texts(&moved.orders.entries));
            record_audit(tx, now, by, "transaction.orders_stayed", moved.from, stayed).await?;
        }
        MoveEnd::Followed {
            came,
            went,
            went_behind,
        } => {
            let mut left = unset(&moved.orders, of_source.clone()).set("to", transaction);
            if let Some(went) = texts(went_behind) {
                left = left.unset("orders_dropped", went);
            }
            record_audit(tx, now, by, "transaction.orders_left", moved.from, left).await?;
            let mut there = of_source.set("from", moved.from);
            if let Some(came) = came {
                there = there
                    .set("orders", texts(&came.entries))
                    .set("orders_by", decided_by(came));
            }
            if let Some(went) = texts(went) {
                there = there.unset("orders_dropped", went);
            }
            record_audit(tx, now, by, "transaction.orders_came", transaction, there).await?;
        }
    }
    Ok(Some(moved))
}

/// Whether un-merging a record that took no orders along leaves some of `kept` that may have been
/// about it: those that name no record, as a person's do once they changed the list. A person's
/// emptied list holds no order, so nothing of it stays to be said.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn stayed_on(
    tx: &mut StoreTx,
    kept: &TransactionRecord,
) -> Result<bool, StoreError> {
    if kept.orders.is_none() {
        return Ok(false);
    }
    let list = tx.orders_of(&[kept.id]).await?.remove(&kept.id);
    Ok(list.is_some_and(|list| {
        let mut entries = list.entries.iter();
        entries.any(|entry| entry.order.is_some() && entry.row.source.is_none())
    }))
}
