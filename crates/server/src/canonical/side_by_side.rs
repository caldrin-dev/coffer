//! Whether one connection says two transactions are two purchases (spec §8.4, M8).
//!
//! A bank reports each purchase once, so two posted records of it are two purchases. That holds
//! for records it listed side by side. A bank that lists by windows can also leave out a posted
//! record it listed before and list the same purchase under a new id: two records it never listed
//! together may be one purchase, and only a person can say. A provider that sends changes says
//! itself what is gone, so what it leaves out is still there.
//!
//! A record keeps only when it was first and last listed. Two whose times don't overlap were never
//! in one answer. Two whose times do may not have been either: the bank may have gone back to the
//! id it had given up. So once a person was asked, only one answer that lists both says they are
//! two.

use std::collections::{BTreeSet, HashSet};

use coffer_domain::ids::{ProviderAccountId, SourceRecordId};
use coffer_domain::matching::DATE_TOLERANCE_DAYS;
use coffer_store::{SourceRecord, StoreError, StoreTx};

use super::posted_connections;

/// Whether a person was asked if two transactions are one purchase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Question {
    /// Nobody was: what was listed at overlapping times counts as listed together.
    Never,
    /// Someone was, whether or not they have answered: no answer had listed the two together.
    Asked,
}

/// Whether the times the two were listed don't overlap.
pub(crate) fn never_side_by_side(one: &SourceRecord, other: &SourceRecord) -> bool {
    one.last_seen_at < other.first_seen_at || other.last_seen_at < one.first_seen_at
}

/// Whether the last answer that listed the one listed the other. Each provider account's records
/// are applied at a time of their own, so for two of them overlapping times have to do.
fn in_one_answer(one: &SourceRecord, other: &SourceRecord) -> bool {
    if one.provider_account == other.provider_account {
        one.last_seen_at == other.last_seen_at
    } else {
        !never_side_by_side(one, other)
    }
}

fn near(one: &SourceRecord, other: &SourceRecord) -> bool {
    let days = (one.fields.posted_on - other.fields.posted_on).get_days();
    i64::from(days.abs()) <= DATE_TOLERANCE_DAYS
}

/// Whether each of `provider_accounts` is listed by windows of days: only then does a record's
/// last sighting say when it was gone.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn listed_by_windows(
    tx: &mut StoreTx,
    provider_accounts: &BTreeSet<ProviderAccountId>,
) -> Result<bool, StoreError> {
    for one in provider_accounts {
        // Only an answer to a window ever sets it.
        if tx.get_provider_account(*one).await?.heard_to.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A person took `moved` out of the transaction of `left`: none of these is another under a new
/// id from now on, so a bind doesn't put them together by that name, and if the person does, no
/// answer parts them. A name a provider gave itself stays.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn forget_renamed(
    tx: &mut StoreTx,
    moved: &SourceRecord,
    left: &[&SourceRecord],
) -> Result<(), StoreError> {
    let names = |one: &SourceRecord, other: &SourceRecord| {
        !one.fields.pending
            && !other.fields.pending
            && one.provider_account == other.provider_account
            && one.replaces.as_ref() == Some(&other.provider_txn_id)
    };
    let mut naming = BTreeSet::new();
    for other in left {
        if names(moved, other) {
            naming.insert(moved.id);
        }
        if names(other, moved) {
            naming.insert(other.id);
        }
    }
    if naming.is_empty()
        || !listed_by_windows(tx, &BTreeSet::from([moved.provider_account])).await?
    {
        return Ok(());
    }
    for one in naming {
        tx.forget_renamed(one).await?;
    }
    Ok(())
}

/// Whether a connection has a posted record in both `one` and `other`, the records of two
/// transactions, that make them two purchases. The posted records `ignored`, such as ones a sync
/// is about to remove, make nothing two, but still say what was listed beside them.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn reported_as_two(
    tx: &mut StoreTx,
    one: &[SourceRecord],
    other: &[SourceRecord],
    ignored: &[&HashSet<SourceRecordId>],
    question: Question,
) -> Result<bool, StoreError> {
    let together = |a: &SourceRecord, b: &SourceRecord| match question {
        Question::Never => !never_side_by_side(a, b),
        Question::Asked => in_one_answer(a, b),
    };
    let posted = posted_connections(one, ignored);
    for connection in posted.intersection(&posted_connections(other, ignored)) {
        let its = |sources: &'_ [SourceRecord]| -> Vec<SourceRecord> {
            let its = sources.iter().filter(|one| one.connection == *connection);
            its.cloned().collect()
        };
        let (one, other) = (its(one), its(other));
        let pairs = || one.iter().flat_map(|a| other.iter().map(move |b| (a, b)));
        if pairs().any(|(a, b)| together(a, b)) || !pairs().any(|(a, b)| near(a, b)) {
            return Ok(true);
        }
        let fed_by = one.iter().chain(&other).map(|one| one.provider_account);
        if !listed_by_windows(tx, &fed_by.collect()).await? {
            return Ok(true);
        }
    }
    Ok(false)
}
