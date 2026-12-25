//! Un-merging: a source record leaves its transaction for one of its own, with the orders that
//! came with it.

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::policy::{WriteArea, authorize_account_change};
use coffer_domain::transactions::{Buyer, Memo, Payee, TransactionOrigin};
use coffer_store::{NewTransaction, SourceRecord, TransactionRecord};

use super::look_again;
use super::shown::representative;
use crate::canonical::apply_imported_fields;
use crate::canonical::by_hand::return_to_person;
use crate::canonical::orders::{attach_source, stayed_on};
use crate::canonical::side_by_side::forget_renamed;
use crate::http::idempotency::IdempotencySlot;
use crate::http::problem::ProblemCode;
use crate::ledger::transactions::{TransactionView, attribution};
use crate::ledger::unseen::view_in_tx;
use crate::ledger::{Ledger, LedgerError, audit, complete_created};

const SOURCE_NOT_OWN: &str = "the source is not one of the transaction's records";
const LAST_SOURCE: &str = "a transaction keeps at least one source record";

/// The transaction an un-merge made for the record.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct Unmerged {
    #[serde(flatten)]
    pub created: TransactionView,
    /// The transaction the record left, when its orders all stayed there: a person changed them
    /// since the merge, or an agent gave them and they name no bank record. `null` when orders
    /// went along, or that transaction holds none now.
    #[schema(required)]
    pub orders_stayed_on: Option<TransactionId>,
}

/// The transaction made for `moving`, as the audit log says it.
fn made(created: &TransactionRecord, from: TransactionId, moving: &SourceRecord) -> AuditChanges {
    AuditChanges::new()
        .set("unmerged_from", from)
        .set("account", created.account)
        .set("origin", created.origin.as_str())
        .set("posted_on", created.posted_on)
        .set("transacted_on", created.transacted_on)
        .set("pending", created.pending)
        .set("amount_minor", created.amount_minor)
        .set("currency", created.currency.as_str())
        .set("description", created.raw_description.as_str())
        .set("payee", created.payee.as_ref().map(Payee::as_str))
        .set("memo", created.memo.as_ref().map(Memo::as_str))
        .set("buyer", moving.fields.buyer.as_ref().map(Buyer::as_str))
        .set("source", moving.id)
}

impl Ledger {
    /// Moves `source` out of `transaction` into a new imported transaction
    /// of the same account, with the record's fields and no user state,
    /// flags or candidates. The transaction keeps its user state and shows
    /// the fields of its remaining records (a posted one before a pending
    /// one, then the one seen last); a single split follows a new amount.
    /// Later syncs keep them apart: a record stays on the transaction that
    /// holds it, and the pair is remembered as two purchases. An answer about
    /// records that are now in both ends, and may be asked for again at once.
    /// With `slot`, the idempotency key is completed with the response in the
    /// same transaction.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an unknown transaction or one in a
    /// hidden account; [`LedgerError::Denied`] without write access to its
    /// account; [`LedgerError::Invalid`] when `source` is not one of its
    /// records; [`LedgerError::Conflict`] when it is its only record;
    /// storage failures.
    pub async fn unmerge(
        &self,
        actor: &Actor,
        transaction: TransactionId,
        source: SourceRecordId,
        slot: Option<IdempotencySlot>,
    ) -> Result<TransactionView, LedgerError> {
        let done = self.unmerge_with_orders(actor, transaction, source, slot);
        Ok(done.await?.created)
    }

    /// [`Ledger::unmerge`], saying too where orders stayed. Those that came with the record go
    /// with it, whoever gave them.
    ///
    /// # Errors
    ///
    /// Those of [`Ledger::unmerge`].
    pub async fn unmerge_with_orders(
        &self,
        actor: &Actor,
        transaction: TransactionId,
        source: SourceRecordId,
        slot: Option<IdempotencySlot>,
    ) -> Result<Unmerged, LedgerError> {
        let access = self.access.resolve(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let current = tx.get_transaction(transaction).await?;
        authorize_account_change(actor, &access, current.account, WriteArea::Review)?;
        let Some(moving) = current.sources.iter().find(|s| s.id == source) else {
            return Err(LedgerError::Invalid(SOURCE_NOT_OWN));
        };
        let remaining: Vec<&SourceRecord> =
            current.sources.iter().filter(|s| s.id != source).collect();
        let kept_fields = representative(&remaining);
        // One entered by hand is the person's again without any record.
        if kept_fields.is_none() && !current.entered_by_hand {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, LAST_SOURCE));
        }
        let apart = tx.told_apart_from(current.id).await?;

        let fields = &moving.fields;
        let created = tx
            .insert_transaction(NewTransaction {
                origin: TransactionOrigin::Imported,
                account: current.account,
                posted_on: fields.posted_on,
                transacted_on: fields.transacted_on,
                pending: fields.pending,
                amount_minor: fields.amount_minor,
                currency: current.currency,
                raw_description: fields.description.clone(),
                imported_payee: fields.payee.clone(),
                memo: fields.memo.clone(),
                buyer: fields.buyer.clone(),
                notes: None,
                created_at: now,
            })
            .await?;
        let told = tx.kept_apart(current.account, &[]).await?;
        tx.note_open_questions(&[current.id]).await?;
        let along = attach_source(&mut tx, now, &actor.into(), source, created.id).await?;
        let stayed = along.is_none() && stayed_on(&mut tx, &current).await?;
        let orders_stayed_on = stayed.then_some(current.id);
        forget_renamed(&mut tx, moving, &remaining).await?;
        let two = (current.id, created.id);
        tx.keep_apart(two.0, &[two.1]).await?;
        tx.answer_noted_questions(&[two]).await?;
        let mut changes = AuditChanges::new()
            .unset("source", source)
            .set("unmerged_into", created.id);
        if let Some(kept) = orders_stayed_on {
            changes = changes.set("orders_stayed_on", kept);
        }
        let by = attribution(actor, now);
        let looked_at = [current.id, created.id];
        let changes = if let Some(fields) = kept_fields {
            if current.entered_by_hand {
                // An answer about two that were entered isn't about the record that leaves. One
                // about a bank's purchase may be, so that one goes with the records.
                let mut entered = tx.transactions_by_id(&apart).await?;
                entered.retain(|_, one| one.entered_by_hand);
                let entered: Vec<TransactionId> = entered.into_keys().collect();
                tx.keep_apart(current.id, &entered).await?;
            }
            apply_imported_fields(&mut tx, &current, &fields, changes, &by).await?
        } else {
            return_to_person(&mut tx, &current, &apart, changes, &by).await?
        };
        tx.forget_hold(current.id).await?;
        let of_created = made(&created, current.id, moving);
        for (action, id, changes) in [
            ("transaction.unmerge", current.id, changes),
            ("transaction.unmerged", created.id, of_created),
        ] {
            audit(&mut tx, now, actor, action, "transaction", id, changes).await?;
        }
        super::asking_again::ask_again(&mut tx, now, current.id, created.id).await?;
        look_again(&mut tx, now, moving, told, &looked_at).await?;
        let record = tx.get_transaction(created.id).await?;
        let done = Unmerged {
            created: view_in_tx(&mut tx, &access, &record).await?,
            orders_stayed_on,
        };
        complete_created(&mut tx, slot, &done).await?;
        tx.commit().await?;
        Ok(done)
    }
}
