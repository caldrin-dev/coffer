//! Adding the lines of a card statement to the account it feeds (the statement import design,
//! §7). A line is never placed among other purchases, as `matching` places a bank's records:
//! whoever calls has decided which are new, and which a person is to check.

use std::collections::HashSet;

use coffer_domain::ids::TransactionId;
use coffer_store::{AccountRecord, ProviderAccountRecord, StoreTx};
use jiff::Timestamp;

use super::record::Record;
use super::{Apply, NormalizedTransaction, sync_actor};
use crate::canonical::by_hand::{ask, ask_about_entered};
use crate::sync::SyncError;

const UNUSABLE: &str = "a line of the statement can't be stored";

/// A line that isn't there yet.
pub(in crate::sync) struct Entry {
    pub(in crate::sync) record: NormalizedTransaction,
    /// The purchases that it is flagged as a possible duplicate of.
    pub(in crate::sync) may_be: Vec<TransactionId>,
}

/// Adds each of `entries` to `account` as a purchase with a record of `feed`, then asks once
/// about all that may be a purchase already there, a person's own entry included. Says how many
/// it added.
///
/// # Errors
///
/// [`SyncError::Invalid`] for an entry whose id or amount can't be stored; storage failures.
pub(in crate::sync) async fn add(
    tx: &mut StoreTx,
    now: Timestamp,
    feed: &ProviderAccountRecord,
    account: &AccountRecord,
    entries: Vec<Entry>,
) -> Result<u32, SyncError> {
    let vanishing = HashSet::new();
    let mut apply = Apply::new(tx, now, feed, &vanishing);
    let mut added = Vec::with_capacity(entries.len());
    let mut questions = Vec::new();
    for entry in entries {
        let record = Record::new(entry.record, Some(account.currency))
            .ok_or(SyncError::Invalid(UNUSABLE))?;
        let created = apply.create(account, &record, None, &[]).await?;
        questions.extend(entry.may_be.into_iter().map(|other| (created, other)));
        added.push(created);
    }
    let count = apply.report.created;
    let by = sync_actor();
    ask(tx, now, &by, account.id, &questions).await?;
    ask_about_entered(tx, now, &by, account.id, &added, &[]).await?;
    Ok(count)
}
