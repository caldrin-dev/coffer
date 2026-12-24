//! Adding the lines of a card statement to the account it feeds (the statement import design,
//! §7). A line is never placed among other purchases, as `matching` places a bank's records:
//! whoever calls has decided which are new, and which take the place of what a purchase shows.

use std::collections::HashSet;

use coffer_domain::ids::TransactionId;
use coffer_store::{AccountRecord, ProviderAccountRecord, StoreTx};
use jiff::Timestamp;

use super::record::Record;
use super::{Apply, NormalizedTransaction, sync_actor};
use crate::canonical::by_hand::ask_about_entered;
use crate::sync::SyncError;

const UNUSABLE: &str = "a line of the statement can't be stored";

/// A line that isn't there yet.
pub(in crate::sync) struct Entry {
    pub(in crate::sync) record: NormalizedTransaction,
    /// The purchase it is a changed version of, which shows it from now on and keeps the record
    /// it had. Without one it is a purchase of its own.
    pub(in crate::sync) replaces: Option<TransactionId>,
}

/// How many entries became purchases, and how many joined one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::sync) struct Added {
    pub(in crate::sync) created: u32,
    pub(in crate::sync) attached: u32,
}

/// Adds `entries` to `account` as records of `feed`, then asks once about what a person entered
/// by hand and one of them may be.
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
    for Entry { record, replaces } in entries {
        let record =
            Record::new(record, Some(account.currency)).ok_or(SyncError::Invalid(UNUSABLE))?;
        changed.push(match replaces {
            Some(purchase) => {
                apply.attach(purchase, &record, None).await?;
                purchase
            }
            None => apply.create(account, &record, None, &[]).await?,
        });
    }
    let added = Added {
        created: apply.report.created,
        attached: apply.report.attached,
    };
    ask_about_entered(tx, now, &sync_actor(), account.id, &changed, &[]).await?;
    Ok(added)
}
