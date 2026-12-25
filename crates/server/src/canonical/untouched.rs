//! Deleting purchases that nobody worked on, when a person takes back what brought them: a bank's
//! binding or a statement.

use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::identity::Actor;
use coffer_domain::ids::TransactionId;
use coffer_store::{StoreError, StoreTx, TransactionRecord};
use jiff::Timestamp;

use super::drop_candidates;
use super::orders::unset_orders;

/// Deletes each of `gone`, which hold no record any more, and forgets each question that was
/// about one of them. Beside each is what its audit entry says of the records it held; the
/// orders it goes with, an agent's, are added here.
/// Returns the transactions of the other side of each question.
///
/// # Errors
///
/// Storage failures, including one that still holds a record or is a leg of a transfer link.
pub(crate) async fn delete_untouched(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &Actor,
    gone: Vec<(&TransactionRecord, AuditChanges)>,
) -> Result<Vec<TransactionId>, StoreError> {
    let ids: Vec<TransactionId> = gone.iter().map(|(one, _)| one.id).collect();
    let listed: Vec<TransactionId> = gone
        .iter()
        .flat_map(|(one, _)| one.duplicate_candidates.iter().copied())
        .collect();
    let mut said = Vec::new();
    for (one, changes) in gone {
        said.push((one, unset_orders(tx, one, changes).await?));
    }
    let asking = tx.delete_transactions(&ids).await?;
    let entries = said.into_iter().map(|(one, changes)| AuditEntry {
        actor: actor.into(),
        action: "transaction.delete".to_owned(),
        entity_type: "transaction".to_owned(),
        entity_id: one.id.to_string(),
        changes: changes
            .unset("account", one.account)
            .unset("origin", one.origin.as_str())
            .unset("posted_on", one.posted_on)
            .unset("amount_minor", one.amount_minor)
            .unset("description", one.raw_description.as_str()),
    });
    tx.append_audits(now, &entries.collect::<Vec<_>>()).await?;
    drop_candidates(tx, now, &actor.into(), &asking).await?;
    let asking = asking.into_iter().map(|(asked, _)| asked);
    Ok(asking.chain(listed).collect())
}
