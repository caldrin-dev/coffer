//! Whether one connection says two transactions are two purchases (spec §8.4, M8).
//!
//! A bank reports each purchase once, so two posted records of it are two purchases. That holds
//! for records it listed side by side. A bank that lists by windows can also leave out a posted
//! record it listed before and list the same purchase under a new id: two records it never listed
//! together may be one purchase, and only a person can say. A provider that sends changes says
//! itself what is gone, so what it leaves out is still there.

use std::collections::{BTreeSet, HashSet};

use coffer_domain::ids::{ProviderAccountId, SourceRecordId};
use coffer_domain::matching::DATE_TOLERANCE_DAYS;
use coffer_store::{SourceRecord, StoreError, StoreTx};

use super::posted_connections;

/// Whether one of the two was gone from its provider's answers before the other came.
fn never_side_by_side(one: &SourceRecord, other: &SourceRecord) -> bool {
    one.last_seen_at < other.first_seen_at || other.last_seen_at < one.first_seen_at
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
) -> Result<bool, StoreError> {
    let posted = posted_connections(one, ignored);
    for connection in posted.intersection(&posted_connections(other, ignored)) {
        let its = |sources: &'_ [SourceRecord]| -> Vec<SourceRecord> {
            let its = sources.iter().filter(|one| one.connection == *connection);
            its.cloned().collect()
        };
        let (one, other) = (its(one), its(other));
        let pairs = || one.iter().flat_map(|a| other.iter().map(move |b| (a, b)));
        if !pairs().all(|(a, b)| never_side_by_side(a, b)) || !pairs().any(|(a, b)| near(a, b)) {
            return Ok(true);
        }
        let fed_by = one.iter().chain(&other).map(|one| one.provider_account);
        if !listed_by_windows(tx, &fed_by.collect()).await? {
            return Ok(true);
        }
    }
    Ok(false)
}
