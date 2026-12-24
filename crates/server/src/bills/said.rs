//! What people said of one payment: which bills it paid, and whose it isn't. A merge carries it to
//! the transaction that stays, and nothing but a person takes it back (bill matching design §7).

use std::collections::BTreeSet;

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::Weight;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_store::{BillPaymentRecord, BillRefusalRecord, StoreError, StoreTx};

/// The links and refusals of one transaction that a member or an agent made.
#[derive(Debug, Clone, Default)]
pub(crate) struct SaidOfBills {
    links: Vec<BillPaymentRecord>,
    refusals: Vec<BillRefusalRecord>,
}

impl SaidOfBills {
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        transaction: TransactionId,
    ) -> Result<Self, StoreError> {
        let mut links = tx.bill_payments_of(&[transaction]).await?;
        links.retain(|one| one.link().basis.weight() > Weight::Coffer);
        let refusals = tx.bill_refusals_of(transaction).await?;
        Ok(Self { links, refusals })
    }

    /// Whether a member said any of it themselves, which no agent takes back.
    pub(crate) fn is_a_members(&self) -> bool {
        let links = self.links.iter().map(|one| one.link().basis.weight());
        let refusals = self.refusals.iter().map(|one| one.by.weight());
        links.chain(refusals).any(|by| by == Weight::Member)
    }

    /// Whether one transaction can't hold both: each was linked by hand, or one is linked to an
    /// item that the other was refused for.
    pub(crate) fn contradicts(&self, other: &Self) -> bool {
        !self.links.is_empty() && !other.links.is_empty()
            || self.links_refused_by(other)
            || other.links_refused_by(self)
    }

    fn links_refused_by(&self, other: &Self) -> bool {
        let refused = other.refused();
        let mut links = self.links.iter();
        links.any(|one| refused.contains(&one.bill.item))
    }

    fn refused(&self) -> BTreeSet<PlannedItemId> {
        self.refusals.iter().map(|one| one.item).collect()
    }

    /// Records in `changes` what goes with its transaction.
    pub(crate) fn unset(&self, mut changes: AuditChanges) -> AuditChanges {
        if !self.links.is_empty() {
            let links = self.links.iter().map(|one| {
                let basis = one.link().basis;
                let (bill, paid) = (one.bill, one.amount_minor);
                format!("{} {} {paid} {}", bill.item, bill.on, basis.as_str())
            });
            changes = changes.unset("bill_links", links.collect::<Vec<_>>().join(","));
        }
        if !self.refusals.is_empty() {
            let items = self.refusals.iter().map(|one| one.item.to_string());
            changes = changes.unset("bill_refusals", items.collect::<Vec<_>>().join(","));
        }
        changes
    }

    /// Gives it to `target`, whose own word is `own` and whose amount leaves `room`, above 0 for
    /// money that left. Links count for no more than that, and what contradicts `own` is dropped:
    /// whoever merges agreed to it.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn carry(
        &self,
        tx: &mut StoreTx,
        target: TransactionId,
        own: &Self,
        mut room: i64,
    ) -> Result<(), StoreError> {
        let refused = own.refused();
        let links = self.links.iter();
        let links: Vec<_> = links
            .filter(|one| own.links.is_empty() && !refused.contains(&one.bill.item))
            .collect();
        if !links.is_empty() {
            // A person's word stands above coffer's, which is matched again with what is left.
            for one in tx.bill_payments_of(&[target]).await? {
                tx.delete_bill_payment(target, one.bill).await?;
            }
        }
        for one in links {
            let amount_minor = one.amount_minor.min(room);
            if amount_minor <= 0 {
                break;
            }
            room -= amount_minor;
            tx.put_bill_payment(&BillPaymentRecord {
                transaction: target,
                amount_minor,
                ..*one
            })
            .await?;
        }
        let linked: BTreeSet<PlannedItemId> = own.links.iter().map(|one| one.bill.item).collect();
        for one in &self.refusals {
            let mut same = own.refusals.iter().filter(|other| other.item == one.item);
            let outweighed = same.any(|other| other.by.weight() >= one.by.weight());
            if !outweighed && !linked.contains(&one.item) {
                tx.put_bill_refusal(&BillRefusalRecord {
                    transaction: target,
                    ..*one
                })
                .await?;
            }
        }
        Ok(())
    }
}
