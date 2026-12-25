//! Transactions a person entered by hand, beside those banks report (spec §8.4, M9).
//!
//! The two are never joined without a person: [`ask_about_entered`] flags the pairs that
//! `coffer_domain::matching::pair_by_hand` finds. Once a person merges a bank's record into the
//! one they entered, [`hold_records`], it is an imported transaction like any other, which
//! remembers what they entered. [`return_to_person`] makes it theirs again when a person takes its
//! last record out, by un-merging it or unbinding the account. When a bank takes that record back,
//! it stays as the bank last showed it, like any hold a person worked on, so that what the bank
//! reports next finds it.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::ids::{AccountId, SourceRecordId, TransactionId};
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, Shown, pair_by_hand};
use coffer_domain::transactions::TransactionOrigin;
use coffer_store::{Attribution, StoreError, StoreTx, TransactionRecord};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::{apply_imported_fields, drop_candidates};

/// The days a purchase shown on one of `shown` may be shown on by the other side.
fn days_around(shown: &[Shown]) -> Option<(Date, Date)> {
    let days = || shown.iter().map(|one| one.posted_on);
    let tolerance = Span::new().days(DATE_TOLERANCE_DAYS);
    let first = days().min()?.saturating_sub(tolerance);
    Some((first, days().max()?.saturating_add(tolerance)))
}

/// Adds to `known` what `changed` shows and those of `origin` that may be the same purchases,
/// without those in `asked`.
async fn with_near(
    tx: &mut StoreTx,
    account: AccountId,
    origin: TransactionOrigin,
    changed: &[Shown],
    known: Vec<Shown>,
    asked: &HashSet<TransactionId>,
) -> Result<Vec<Shown>, StoreError> {
    let mut all: BTreeMap<TransactionId, Shown> = BTreeMap::new();
    if let Some(days) = days_around(changed) {
        let amounts: BTreeSet<i64> = changed.iter().map(|one| one.amount_minor).collect();
        for one in tx.shown_near(account, origin, days, amounts).await? {
            all.insert(one.transaction, one);
        }
    }
    // Those that changed say so, over what was just read of them.
    all.extend(known.into_iter().map(|one| (one.transaction, one)));
    all.retain(|id, _| !asked.contains(id));
    Ok(all.into_values().collect())
}

/// Asks about the transactions of `account` that a person entered by hand and that a bank may
/// report too, where one of the two is among `changed`: the later one is flagged with the
/// earlier. Neither is in another such question, nor in one that was answered about the two,
/// even while the answer waits for held records; the records `gone` count as deleted. A question
/// that a merge left between two entered by hand is no such one. Those entered before coffer asked
/// count as changed, the first time. Returns how many weren't flagged before.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn ask_about_entered(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &AuditActor,
    account: AccountId,
    changed: &[TransactionId],
    gone: &[&HashSet<SourceRecordId>],
) -> Result<u32, StoreError> {
    if !tx.has_entered_by_hand(account).await? {
        return Ok(0);
    }
    let mut looked_at = tx.take_unasked(account).await?;
    looked_at.extend(changed);
    if looked_at.is_empty() {
        return Ok(0);
    }
    let changed = tx.shown_now(account, &looked_at).await?.into_iter();
    let (entered, reported): (Vec<_>, Vec<_>) =
        changed.partition(|(origin, _)| *origin == TransactionOrigin::Manual);
    let entered: Vec<Shown> = entered.into_iter().map(|(_, shown)| shown).collect();
    let reported: Vec<Shown> = reported.into_iter().map(|(_, shown)| shown).collect();
    let questions = tx.questions_by_hand(account).await?.into_iter();
    let asked: HashSet<TransactionId> = questions.flat_map(|(one, other)| [one, other]).collect();
    let (manual, imported) = (TransactionOrigin::Manual, TransactionOrigin::Imported);
    let near_reported = with_near(tx, account, manual, &reported, entered.clone(), &asked).await?;
    let near_entered = with_near(tx, account, imported, &entered, reported, &asked).await?;
    if near_reported.is_empty() || near_entered.is_empty() {
        return Ok(0);
    }
    let answers = tx.kept_apart(account, gone).await?.into_iter();
    let answers = answers.filter(|side| side.stands || side.waits);
    let apart: HashSet<_> = answers.map(|side| (side.transaction, side.from)).collect();
    let pairs = pair_by_hand(&near_reported, &near_entered, |one, other| {
        apart.contains(&(one, other))
    });
    // All at once: the first look at years of them would hold the write lock for as many writes.
    let questions: Vec<_> = pairs
        .into_iter()
        .map(|(entered, reported)| (entered.max(reported), entered.min(reported)))
        .collect();
    ask(tx, now, actor, account, &questions).await
}

/// Flags the first of each of `questions`, two transactions of `account`, as a possible duplicate
/// of the second. Returns how many weren't flagged before.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn ask(
    tx: &mut StoreTx,
    now: Timestamp,
    actor: &AuditActor,
    account: AccountId,
    questions: &[(TransactionId, TransactionId)],
) -> Result<u32, StoreError> {
    if questions.is_empty() {
        return Ok(0);
    }
    let flagged = tx.ask_by_hand(account, questions).await?;
    let audited: Vec<AuditEntry> = questions
        .iter()
        .map(|&(later, earlier)| AuditEntry {
            actor: actor.clone(),
            action: "transaction.possible_duplicate".to_owned(),
            entity_type: "transaction".to_owned(),
            entity_id: later.to_string(),
            changes: AuditChanges::new()
                .set("possible_duplicate", true)
                .set("duplicate_candidates", earlier),
        })
        .collect();
    tx.append_audits(now, &audited).await?;
    Ok(flagged)
}

/// `entered`, a manual transaction, is about to hold a bank's record: it becomes an imported
/// one that remembers what the person entered. Appends that to `changes`.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn hold_records(
    tx: &mut StoreTx,
    entered: TransactionId,
    changes: AuditChanges,
) -> Result<AuditChanges, StoreError> {
    tx.hand_to_bank(entered).await?;
    let (from, to) = (TransactionOrigin::Manual, TransactionOrigin::Imported);
    Ok(changes.change("origin", from.as_str(), to.as_str()))
}

/// Makes `transaction`, which a person entered by hand and whose last record a person took out,
/// theirs again: a manual transaction of the day, amount, description and memo they entered, with
/// everything they did to it since. `apart` are the ones it was told apart from while it held
/// a record, which it still is: none if the caller keeps those of several apart at once
/// ([`StoreTx::keep_each_apart`]). Appends what changed to `changes`.
///
/// A question between it and another that no bank reports either is dropped, audited by `actor`:
/// the two can't be merged, and an open question keeps each from being asked about with what a
/// bank reports next. Returns the other side of each, to be looked at again with it.
///
/// # Errors
///
/// `NotFound` if it wasn't entered by hand; storage failures.
pub(crate) async fn return_to_person(
    tx: &mut StoreTx,
    actor: &AuditActor,
    transaction: &TransactionRecord,
    apart: &[TransactionId],
    changes: AuditChanges,
    by: &Attribution,
) -> Result<(AuditChanges, Vec<TransactionId>), StoreError> {
    let id = transaction.id;
    let entered = tx.as_entered(id).await?.ok_or(StoreError::NotFound)?;
    let changes = apply_imported_fields(tx, transaction, &entered, changes, by).await?;
    tx.hand_back(id).await?;
    if !apart.is_empty() {
        tx.keep_apart(id, apart).await?;
    }
    let over = tx.questions_by_hand_only(id).await?;
    drop_candidates(tx, by.at, actor, &over).await?;
    let others = over.into_iter();
    let others = others.map(|(one, other)| if one == id { other } else { one });
    let (from, to) = (TransactionOrigin::Imported, TransactionOrigin::Manual);
    let changes = changes.change("origin", from.as_str(), to.as_str());
    Ok((changes, others.collect()))
}
