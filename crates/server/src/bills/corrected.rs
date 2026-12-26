//! What a bank's correction of a payment does to the bills it paid: nothing (bill matching design §5,
//! §7). It is the same payment, so its link stays, and a bill that was paid goes on costing what was
//! planned when it was paid, with only what the bank took off it left to pay. This runs before any
//! link is judged, so nothing after it has to tell a corrected payment from another.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::BillId;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::plan::CalendarMonth;
use coffer_store::{StoreError, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;

use super::kept::{self, Standing};

/// Has the links of the payments that banks corrected since bills were last matched follow them, and
/// notes on each what that took off a bill that was paid.
///
/// Only the corrected payments that have a link are read, and of the plan only the items they pay,
/// however many bills there are.
///
/// # Errors
///
/// Storage failures.
pub(super) async fn follow(
    tx: &mut StoreTx,
    now: Timestamp,
    (day, month): (Date, CalendarMonth),
) -> Result<(), StoreError> {
    let was = tx.corrected_payments().await?;
    if !was.is_empty() {
        let paying: Vec<TransactionId> = was.keys().copied().collect();
        let links = tx.bill_payments_of(&paying).await?;
        let bills: BTreeSet<BillId> = links.iter().map(|one| one.bill).collect();
        let items: BTreeSet<PlannedItemId> = bills.iter().map(|bill| bill.item).collect();
        let mut before = BTreeMap::new();
        for &item in &items {
            before.extend(read(tx, item, (day, month), &was).await?);
        }
        for (&payment, &was) in &was {
            if let Some(link) = tx.follow_payment(payment).await? {
                let changes = AuditChanges::new()
                    .set("item", link.bill.item)
                    .set("due_on", link.bill.on)
                    .change("amount_minor", was, link.amount_minor);
                super::audit_changes(tx, now, "bill.link_corrected", &link, changes).await?;
            }
        }
        let mut after = BTreeMap::new();
        for item in items {
            after.extend(read(tx, item, (day, month), &BTreeMap::new()).await?);
        }
        for link in links {
            let of_item = before.get(&link.bill.item).zip(after.get(&link.bill.item));
            // Nobody knows how the bills stand of an item that can't be read.
            let Some((was, is)) = of_item else {
                continue;
            };
            let key = (link.transaction, link.bill.on);
            let taken = if was.was_paid(link.bill.on) {
                let taken = was.taken(key) + was.pays(key) - is.pays(key);
                taken.max(0)
            } else {
                0
            };
            tx.set_taken_by_banks(link.transaction, link.bill, taken)
                .await?;
        }
    }
    tx.corrections_followed().await
}

/// How the bills of `item` stand with the payments of `was` at those amounts. `None` for an item that
/// can't be read.
async fn read(
    tx: &mut StoreTx,
    item: PlannedItemId,
    (day, month): (Date, CalendarMonth),
    was: &BTreeMap<TransactionId, i64>,
) -> Result<Option<(PlannedItemId, Standing)>, StoreError> {
    let read = async {
        let bills = tx.item_bills(item, month).await?;
        let dates = kept::every_date(&bills, day);
        Standing::read_as_of(tx, &bills, &dates, day, was).await
    };
    match read.await {
        Ok(standing) => Ok(Some((item, standing))),
        Err(error) if error.is_database_fault() => Err(error),
        Err(_) => Ok(None),
    }
}
