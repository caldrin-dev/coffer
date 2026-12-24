//! Adding the lines of a card statement to the account it feeds (the statement import design,
//! §7). A line is never placed among other purchases, as `matching` places a bank's records:
//! whoever calls has decided which are new, which take the place of what a purchase shows, and
//! which a person is to check.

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
    /// The purchase it is a changed version of, which shows it from now on and keeps the record
    /// it had. Without one it is a purchase of its own.
    pub(in crate::sync) replaces: Option<TransactionId>,
    /// The purchases that a purchase of its own is flagged as a possible duplicate of.
    pub(in crate::sync) may_be: Vec<TransactionId>,
}

/// How many entries became purchases, and how many joined one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::sync) struct Added {
    pub(in crate::sync) created: u32,
    pub(in crate::sync) attached: u32,
}

/// Adds `entries` to `account` as records of `feed`, then asks once about all that may be a
/// purchase already there, a person's own entry included.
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
) -> Result<Added, SyncError> {
    let vanishing = HashSet::new();
    let mut apply = Apply::new(tx, now, feed, &vanishing);
    let mut changed = Vec::with_capacity(entries.len());
    let mut questions = Vec::new();
    for entry in entries {
        let record = Record::new(entry.record, Some(account.currency))
            .ok_or(SyncError::Invalid(UNUSABLE))?;
        changed.push(if let Some(purchase) = entry.replaces {
            apply.attach(purchase, &record, None).await?;
            purchase
        } else {
            let created = apply.create(account, &record, None, &[]).await?;
            questions.extend(entry.may_be.into_iter().map(|other| (created, other)));
            created
        });
    }
    let added = Added {
        created: apply.report.created,
        attached: apply.report.attached,
    };
    let by = sync_actor();
    ask(tx, now, &by, account.id, &questions).await?;
    ask_about_entered(tx, now, &by, account.id, &changed, &[]).await?;
    Ok(added)
}
