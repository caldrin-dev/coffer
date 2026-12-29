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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{ProviderAccountId, SourceRecordId, StatementImportId, TransactionId};
use coffer_domain::matching::DATE_TOLERANCE_DAYS;
use coffer_store::{MovedLine, SourceRecord, StatementProof, StoreError, StoreTx};
use jiff::Timestamp;

use super::{drop_candidates, posted_by};
use crate::sync::apply::sync_actor;

/// Whether a person was asked if two transactions are one purchase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Question {
    /// Nobody was: what was listed at overlapping times counts as listed together.
    Never,
    /// Someone was, whether or not they have answered: no answer had listed the two together.
    Asked,
}

/// What makes two transactions two purchases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Apart {
    /// A bank reported both, or one statement file listed both as they are now.
    Reported,
    /// Only statement files say so, each of which listed one of the two only as it was before a
    /// merge. Taking that line out may leave one purchase.
    ListedBefore,
}

/// Whether the times the two were listed don't overlap.
pub(crate) fn never_side_by_side(one: &SourceRecord, other: &SourceRecord) -> bool {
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

/// How provider accounts list what they report, each looked up once: for comparing one
/// transaction with thousands under the write lock.
#[derive(Default)]
pub(crate) struct Feeds {
    windows: HashMap<ProviderAccountId, bool>,
    statements: HashMap<ProviderAccountId, bool>,
}

impl Feeds {
    /// [`listed_by_windows`] of one.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn by_windows(
        &mut self,
        tx: &mut StoreTx,
        one: ProviderAccountId,
    ) -> Result<bool, StoreError> {
        if let Some(known) = self.windows.get(&one) {
            return Ok(*known);
        }
        let known = listed_by_windows(tx, &BTreeSet::from([one])).await?;
        self.windows.insert(one, known);
        Ok(known)
    }

    async fn takes_statements(
        &mut self,
        tx: &mut StoreTx,
        one: ProviderAccountId,
    ) -> Result<bool, StoreError> {
        if let Some(known) = self.statements.get(&one) {
            return Ok(*known);
        }
        let known = tx.takes_statements(one).await?;
        self.statements.insert(one, known);
        Ok(known)
    }

    /// Whether a bank ends the open question about `one` and `other`, the records of two
    /// transactions: as [`reported_as_two`], but for what statements say.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn end_question(
        &mut self,
        tx: &mut StoreTx,
        one: &[SourceRecord],
        other: &[SourceRecord],
    ) -> Result<bool, StoreError> {
        for by in posted_by(one, &[]).intersection(&posted_by(other, &[])) {
            if !self.takes_statements(tx, *by).await?
                && (listed_as_two(*by, one, other, Question::Asked)
                    || !self.by_windows(tx, *by).await?)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Whether what `by` listed of `one` and of `other` makes them two purchases, if it lists by
/// windows: it listed a record of each together, or none of the one near any of the other.
fn listed_as_two(
    by: ProviderAccountId,
    one: &[SourceRecord],
    other: &[SourceRecord],
    question: Question,
) -> bool {
    let together = |a: &SourceRecord, b: &SourceRecord| match question {
        Question::Never => !never_side_by_side(a, b),
        // Whether the last answer that listed the one listed the other.
        Question::Asked => a.last_seen_at == b.last_seen_at,
    };
    let its = |one: &&SourceRecord| one.provider_account == by;
    let pairs = || {
        let ones = one.iter().filter(its);
        ones.flat_map(|a| other.iter().filter(its).map(move |b| (a, b)))
    };
    pairs().any(|(a, b)| together(a, b)) || !pairs().any(|(a, b)| near(a, b))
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

/// Forgets each question that a statement answers since its lines `moved` to other records: one of
/// the two shows such a record, and the other shows the record of another line of that file.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn drop_proven_by_moved(
    tx: &mut StoreTx,
    now: Timestamp,
    moved: &[MovedLine],
) -> Result<(), StoreError> {
    let mut by_file: BTreeMap<StatementImportId, HashSet<TransactionId>> = BTreeMap::new();
    for line in moved.iter().filter(|line| line.shown) {
        by_file
            .entry(line.import)
            .or_default()
            .insert(line.purchase);
    }
    for (file, about) in by_file {
        let lines = tx.statement_import_lines(file).await?.into_iter();
        let shown: Vec<TransactionId> = lines
            .filter(|line| line.record.shown)
            .map(|line| line.record.transaction)
            .collect();
        let mut proven = tx.questions_among(&shown).await?;
        proven.retain(|(one, other)| about.contains(one) || about.contains(other));
        drop_candidates(tx, now, &sync_actor(), &proven).await?;
    }
    Ok(())
}

/// Whether a provider account has a posted record in both `one` and `other`, the records of two
/// transactions, that make them two purchases, and if so how: [`Apart::Reported`] as soon as any
/// account says so for good. Two ids the bank gave one account in turn are two
/// provider accounts, and say nothing of each other. The posted records `ignored`, such as ones a sync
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
) -> Result<Option<Apart>, StoreError> {
    let posted = posted_by(one, ignored);
    let mut listed_before = None;
    for by in posted.intersection(&posted_by(other, ignored)) {
        if tx.takes_statements(*by).await? {
            // Its records are never seen again, so what says they are two is one file that
            // lists both purchases. No sync takes a statement's record back.
            let of = |sources: &[SourceRecord]| {
                let mut its = sources.iter().filter(|one| one.provider_account == *by);
                its.find_map(|one| one.transaction)
            };
            if let (Some(one), Some(other)) = (of(one), of(other))
                && !tx
                    .proven_apart(one, &[other], StatementProof::AgainstMerging)
                    .await?
                    .is_empty()
            {
                // The proof that would end a question is the one that goes by what both show.
                let shown = tx
                    .proven_apart(one, &[other], StatementProof::EndsQuestion)
                    .await?;
                if !shown.is_empty() {
                    return Ok(Some(Apart::Reported));
                }
                listed_before = Some(Apart::ListedBefore);
            }
            continue;
        }
        if listed_as_two(*by, one, other, question)
            || !listed_by_windows(tx, &BTreeSet::from([*by])).await?
        {
            return Ok(Some(Apart::Reported));
        }
    }
    Ok(listed_before)
}
