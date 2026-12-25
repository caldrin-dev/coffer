//! Removing a record its bank no longer lists, and what replaces a hold: the record matching put
//! in its place takes over the orders that came with it (order links design §2).

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::SourceRecordId;
use coffer_domain::transactions::TransactionFlag;
use coffer_store::SourceRecord;

use super::{Apply, Record, sync_actor};
use crate::canonical::drop_candidate;
use crate::canonical::orders::unset_orders;
use crate::sync::SyncError;

impl Apply<'_> {
    /// Notes which vanished holds `source`, just placed in a transaction with `sources` for
    /// `record`, replaces: the one it names, else the one matching found it alike, the latest,
    /// with those of its amount, which are that purchase listed before under other ids.
    pub(super) fn note_replaced(
        &mut self,
        source: SourceRecordId,
        record: &Record,
        sources: &[SourceRecord],
    ) {
        let holds = sources.iter().filter(|one| {
            one.id != source
                && one.fields.pending
                && one.provider_account == self.provider_account
                && self.vanished.contains(&one.id)
        });
        let holds: Vec<&SourceRecord> = holds.collect();
        let named = record.replaces.as_deref();
        let named = holds
            .iter()
            .find(|one| Some(one.provider_txn_id.as_str()) == named);
        if let Some(named) = named {
            self.replaced.insert(named.id, source);
            return;
        }
        let latest = holds.iter().max_by_key(|one| (one.first_seen_at, one.id));
        let Some(amount) = latest.map(|one| one.fields.amount_minor) else {
            return;
        };
        for hold in holds {
            if hold.fields.amount_minor == amount {
                self.replaced.entry(hold.id).or_insert(source);
            }
        }
    }

    /// Step 3 for one vanished record: deletes it; a transaction left
    /// without records is deleted when it holds nothing a person did, otherwise
    /// kept and flagged `SourceRemoved`. So one entered by hand still shows what
    /// the bank last said: a later record finds it as it finds any such hold.
    pub(super) async fn remove(&mut self, source: SourceRecord) -> Result<(), SyncError> {
        let replacement = self.replaced.get(&source.id).copied();
        let Some(transaction) = source.transaction else {
            return Ok(self.tx.delete_source(source.id, replacement).await?);
        };
        let mut remaining = self.tx.sources_of(transaction).await?;
        remaining.retain(|one| one.id != source.id);
        // What took its place is the same purchase, whether or not it names it.
        for one in &remaining {
            if one.provider_account == source.provider_account {
                self.tx.parted_like(source.id, one.id).await?;
            }
        }
        self.tx.delete_source(source.id, replacement).await?;
        if !remaining.is_empty() {
            self.touched.insert(transaction);
            let changes = AuditChanges::new().unset("source", source.id);
            self.audit("transaction.detach_source", transaction, changes)
                .await?;
            return self
                .follow_new_owner(transaction, &source, &remaining)
                .await;
        }
        let current = self.tx.get_transaction(transaction).await?;
        if !current.is_someones() {
            let listing = self.tx.listed_as_candidate(transaction).await?;
            let changes = unset_orders(self.tx, &current, AuditChanges::new()).await?;
            self.tx.delete_transaction(transaction).await?;
            self.touched.remove(&transaction);
            // The other side of each question it was in may be the same purchase as another.
            self.touched.extend(&current.duplicate_candidates);
            let changes = changes
                .unset("account", current.account)
                .unset("origin", current.origin.as_str())
                .unset("posted_on", current.posted_on)
                .unset("amount_minor", current.amount_minor)
                .unset("description", current.raw_description.as_str())
                .unset("source", source.id);
            self.audit("transaction.delete", transaction, changes)
                .await?;
            self.report.deleted += 1;
            for other in listing {
                drop_candidate(self.tx, self.now, &sync_actor(), other, transaction).await?;
                self.touched.insert(other);
            }
        } else if !current.flags.contains(&TransactionFlag::SourceRemoved) {
            self.tx
                .set_flag(transaction, TransactionFlag::SourceRemoved, true)
                .await?;
            let changes = AuditChanges::new().unset("source", source.id).change(
                "source_removed",
                false,
                true,
            );
            self.audit("transaction.source_removed", transaction, changes)
                .await?;
            self.report.source_removed += 1;
        }
        Ok(())
    }
}
