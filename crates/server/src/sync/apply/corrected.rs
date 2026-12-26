//! What a fetch changes of the imported fields of a transaction there is. Every such change goes
//! through [`Apply::imported_changes`], whose caller has to say whether the bank corrects the
//! payment that the transaction shows or the transaction shows another record from now on: only the
//! first leaves alone what the payment paid of bills (bill matching design §5).

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::{ProviderAccountId, SourceRecordId};
use coffer_domain::transactions::TransactionOrigin;
use coffer_store::{ImportedFields, SourceRecord, TransactionRecord};

use super::{Apply, Record, sync_attribution};
use crate::canonical::apply_imported_fields;
use crate::sync::SyncError;

/// What a transaction shows from now on.
#[derive(Debug, Clone, Copy)]
pub(super) enum Shows {
    /// The payment it showed, as this record of the same bank says it now.
    Corrected(SourceRecordId),
    /// Another of its records, or one that joined it.
    Another,
}

impl Shows {
    /// `known`, as it was before, says something else now. A transaction with several records may
    /// have shown another.
    pub(super) fn updated(current: &TransactionRecord, known: &SourceRecord) -> Self {
        if is_shown(current, known) {
            Self::Corrected(known.id)
        } else {
            Self::Another
        }
    }

    /// `record` of the provider account `by`, stored as `source`, joins `current`, which is as it
    /// was before. It corrects the payment if it takes the place of the record of `by` that
    /// `current` showed: a payment under another id.
    pub(super) fn joined(
        current: &TransactionRecord,
        record: &Record,
        (source, by): (SourceRecordId, ProviderAccountId),
    ) -> Self {
        let own = current.sources.iter();
        let own = own.filter(|one| one.provider_account == by);
        let own: Vec<&SourceRecord> = own.collect();
        let is_named =
            |one: &&&SourceRecord| record.replaces.as_deref() == Some(one.provider_txn_id.as_str());
        let takes_its_place = match own.iter().find(is_named) {
            Some(named) => is_shown(current, named),
            None => own.iter().any(|one| is_shown(current, one)),
        };
        if takes_its_place {
            Self::Corrected(source)
        } else {
            Self::Another
        }
    }
}

fn is_shown(current: &TransactionRecord, one: &SourceRecord) -> bool {
    one.fields.amount_minor == current.amount_minor
}

impl Apply<'_> {
    /// Applies `fields` to `current`'s imported fields as an audited update
    /// of its own, if they change anything.
    pub(super) async fn update_imported_fields(
        &mut self,
        current: &TransactionRecord,
        fields: &ImportedFields,
        shows: Shows,
    ) -> Result<(), SyncError> {
        let changes = self
            .imported_changes(current, fields, shows, AuditChanges::new())
            .await?;
        if !changes.is_empty() {
            self.audit("transaction.imported_update", current.id, changes)
                .await?;
            self.report.updated += 1;
        }
        Ok(())
    }

    /// Applies `fields` to `current`'s imported fields, appending what
    /// changed to `changes`. A pending record never overwrites a posted
    /// transaction.
    pub(super) async fn imported_changes(
        &mut self,
        current: &TransactionRecord,
        fields: &ImportedFields,
        shows: Shows,
        changes: AuditChanges,
    ) -> Result<AuditChanges, SyncError> {
        // One entered by hand has shown no bank's record yet: its first one says it all.
        let entered = current.origin == TransactionOrigin::Manual;
        if !current.pending && fields.pending && !entered {
            return Ok(changes);
        }
        if let Shows::Corrected(source) = shows
            && current.amount_minor != fields.amount_minor
        {
            self.tx
                .note_correction(current.id, fields.amount_minor, source)
                .await?;
        }
        let by = sync_attribution(self.now);
        Ok(apply_imported_fields(self.tx, current, fields, changes, &by).await?)
    }
}
