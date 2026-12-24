//! Resolving possible duplicates (spec §6.2, §8.4): merging two
//! transactions of one account, of which one at least holds a provider's
//! record, un-merging a source record into a transaction of its own, and
//! dismissing a `PossibleDuplicate` flag. Each needs `Write` on every
//! account involved and is audited, attributed to the member and the agent
//! token they act through.
//!
//! Merge never loses data:
//!
//! - When exactly one was entered by hand, it is the target whichever way the merge is
//!   asked (M9). With its first record it becomes an imported transaction that shows
//!   what the record says, and it goes back to what was entered when its
//!   last one is un-merged; see `canonical::by_hand`.
//! - The target keeps its own user state (payee, notes, review, assignee,
//!   splits). The duplicate's user state is never combined with it: a merge
//!   of a duplicate holding any is refused unless the caller discards it,
//!   and the discarded values are recorded in the audit `before`.
//! - The target keeps its imported fields, except that a pending target
//!   merged with a posted duplicate takes the duplicate's (as when the
//!   sync attaches a posted record to its pending form), and that two of one
//!   card's statements show the line that came last; a single split
//!   follows a new amount.
//! - A transfer link is user state too (spec §8.12 T7): a target keeps its own, and the
//!   duplicate's is ended if the caller discards it, which needs write access to the other leg.
//! - A goal link the caller can't see goes to the target's splits where one can hold it, see
//!   `unseen::carry_unseen_links`.
//!
//! A token holding `review` without `everything` merges only two that one of them lists as its
//! possible duplicate now, and discards only at both revisions it read.
//! - The duplicate's candidacies move to the target: its own candidates
//!   become the target's, and transactions listing it list the target
//!   instead, unless someone said that one isn't the target.
//!
//! Stale candidate pairs are forgotten after a merge; see
//! [`crate::canonical`]. Dismissing a pair and un-merging one are remembered
//! as an answer about the records of the two, which goes wherever they do
//! (see `coffer_store`'s `kept_apart`). When a merge or an un-merge ends one,
//! what it kept from being asked is looked at again there and then.

use std::collections::BTreeSet;

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::policy::{AccountLevel, WriteArea, authorize_account, authorize_account_change};
use coffer_domain::transactions::{Memo, Payee, ReviewStatus, TransactionFlag, TransactionOrigin};
use coffer_store::{
    ImportedFields, KeptApart, NewTransaction, SourceRecord, StoreError, StoreTx, TransactionRecord,
};
use jiff::Timestamp;

use super::transactions::{
    Revision, TransactionView, attribution, check_revision, current_splits, splits_value,
};
use super::transfer_links::discard_in_merge;
use super::unseen::{carry_unseen_links, view_in_tx};
use super::{Ledger, LedgerError, audit, complete_created};
use crate::canonical::by_hand::{ask_about_entered, hold_records, return_to_person};
use crate::canonical::{
    apply_imported_fields, drop_candidate, drop_stale_candidates, posted_by,
    side_by_side::{Question, forget_renamed, reported_as_two},
};
use crate::http::idempotency::IdempotencySlot;
use crate::http::problem::ProblemCode;
use crate::sync::{SyncError, apply};

const MERGE_SELF: &str = "a transaction cannot be merged with itself";
const MERGE_ACROSS_ACCOUNTS: &str = "only transactions of the same account can be merged";
const MERGE_NOT_IMPORTED: &str =
    "neither transaction holds a bank's record: delete the one entered twice by hand";
/// A merge the wrong way round, where discarding the duplicate's own work would not do.
pub(crate) const MERGE_INTO_ENTERED: &str = "the transaction entered by hand is the one kept, and the other has work of its own that \
     would be lost: merge into the one entered by hand, with discard_duplicate_state to discard \
     the other's";
/// The duplicate has nothing of its own but that a person typed it.
pub(crate) const MERGE_DROPS_ENTRY: &str = "the duplicate was entered by hand too, so merging would \
     delete what was typed: set discard_duplicate_state to discard it";
const MERGE_REPORTED_APART: &str =
    "both transactions hold a posted record of the same connection: they are distinct purchases";
const MERGE_CONFLICT: &str = "the duplicate has notes, splits, a review, an assignee, an edited \
                              payee or something else of its own: set discard_duplicate_state \
                              to discard them";
/// Said only of two transactions the token may change.
const MERGE_NOT_FLAGGED: &str = "a token without `everything` merges two transactions only while \
     one lists the other in its `duplicate_candidates`, and neither of these does: ask a member \
     to merge them if they are one purchase";
const DISCARD_UNREAD: &str = "discard_duplicate_state needs expected_revision and \
     expected_duplicate_revision: read both transactions and send the revision of each";
const SOURCE_NOT_OWN: &str = "the source is not one of the transaction's records";
const LAST_SOURCE: &str = "a transaction keeps at least one source record";
/// A dismissal of another question than the one there is. It says the same of an id there is
/// nothing of, or in an account the caller isn't shown.
const ASKED_ANEW: &str = "these are not the ones it may duplicate now: look at the question again";

/// `ids`, comma-separated; `None` when there are none.
fn listed(ids: &[TransactionId]) -> Option<String> {
    (!ids.is_empty()).then(|| {
        ids.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
    })
}

/// What a merge may do with the `review` area alone: only answer a question coffer asked, and
/// discard only what was read.
fn merge_by_area(
    flagged: bool,
    discard_duplicate_state: bool,
    expected: &MergedRevisions,
) -> Result<(), LedgerError> {
    if !flagged {
        return Err(LedgerError::BeyondArea(MERGE_NOT_FLAGGED));
    }
    if discard_duplicate_state && (expected.target.is_none() || expected.duplicate.is_none()) {
        return Err(LedgerError::Invalid(DISCARD_UNREAD));
    }
    Ok(())
}

/// The imported fields `record` shows.
fn imported_fields(record: &TransactionRecord) -> ImportedFields {
    ImportedFields {
        posted_on: record.posted_on,
        transacted_on: record.transacted_on,
        pending: record.pending,
        amount_minor: record.amount_minor,
        description: record.raw_description.clone(),
        payee: record.imported_payee.clone(),
        memo: record.memo.clone(),
        buyer: record.buyer.clone(),
    }
}

/// The record whose fields a transaction holding `sources` shows: a posted
/// one before any pending one (a pending record never overwrites a posted
/// transaction), then the one seen last.
fn representative(sources: &[&SourceRecord]) -> Option<ImportedFields> {
    sources
        .iter()
        .max_by_key(|source| {
            (
                !source.fields.pending,
                source.last_seen_at,
                source.fields.posted_on,
                source.id,
            )
        })
        .map(|source| source.fields.clone())
}

/// What two purchases of one card's statements show once they are one: the line that came last,
/// since a correction comes after what it corrects (the statement import design, §5). `None`
/// for any others.
async fn last_line(
    tx: &mut StoreTx,
    target: &TransactionRecord,
    duplicate: &TransactionRecord,
) -> Result<Option<ImportedFields>, StoreError> {
    let (one, other) = (&target.sources, &duplicate.sources);
    for by in posted_by(one, &[]).intersection(&posted_by(other, &[])) {
        if tx.takes_statements(*by).await? {
            let all: Vec<&SourceRecord> = one.iter().chain(other).collect();
            return Ok(representative(&all));
        }
    }
    Ok(None)
}

/// The duplicate's audit record as it is merged away: what identified it,
/// and every user value and candidacy that goes with it.
fn merged_away(
    duplicate: &TransactionRecord,
    target: TransactionId,
) -> Result<AuditChanges, LedgerError> {
    let mut changes = AuditChanges::new()
        .set("merged_into", target)
        .unset("account", duplicate.account)
        .unset("origin", duplicate.origin.as_str())
        .unset("posted_on", duplicate.posted_on)
        .unset("amount_minor", duplicate.amount_minor)
        .unset("description", duplicate.raw_description.as_str());
    if let Some(notes) = &duplicate.notes {
        changes = changes.unset("notes", notes.as_str());
    }
    if duplicate.payee_edited {
        changes = changes.unset("payee", duplicate.payee.as_ref().map(Payee::as_str));
    }
    if duplicate.review == ReviewStatus::Reviewed {
        changes = changes.unset("review", duplicate.review.as_str());
    }
    if let Some(assignee) = duplicate.assignee {
        changes = changes.unset("assignee", assignee);
    }
    if !duplicate.splits.is_empty() {
        changes = changes.unset("splits", splits_value(&current_splits(duplicate))?);
    }
    if let Some(candidates) = listed(&duplicate.duplicate_candidates) {
        changes = changes.unset("duplicate_candidates", candidates);
    }
    if let Some(link) = &duplicate.transfer_link {
        changes = changes.unset("transfer_link", link.id);
    }
    Ok(changes)
}

/// Looks again at what a merge or an un-merge that moved `moved` changed.
async fn look_again(
    tx: &mut StoreTx,
    now: Timestamp,
    moved: &SourceRecord,
    before: Vec<KeptApart>,
    changed: &[TransactionId],
) -> Result<(), LedgerError> {
    let looked = apply::look_again(tx, now, moved, before, changed).await;
    looked.map_err(|error| match error {
        SyncError::Store(error) => error.into(),
        _ => LedgerError::Internal("possible duplicates could not be looked at again"),
    })
}

/// Deletes `duplicate`, merged into `target`, moving its records and its
/// candidacies to the target: its own candidates become the target's and
/// transactions listing it list the target instead, apart from those the
/// target is known not to be. Sets or clears the target's
/// `PossibleDuplicate` flag to match its candidates, appending all to
/// `changes`. Returns them with the transactions that listed the
/// duplicate, each with whether it only loses it: it already listed the
/// target, or isn't to.
async fn delete_into(
    tx: &mut StoreTx,
    target: &TransactionRecord,
    duplicate: &TransactionRecord,
    mut changes: AuditChanges,
) -> Result<(AuditChanges, Vec<(TransactionId, bool)>), StoreError> {
    let mut answered = tx.told_apart_from(target.id).await?;
    let asking = tx.listed_as_candidate(target.id).await?;
    let listing = tx.listed_as_candidate(duplicate.id).await?;
    let mut never = answered.clone();
    if target.entered_by_hand {
        // It is asked about with what a bank reports, never with another one entered by hand.
        let others = duplicate.duplicate_candidates.iter().chain(&listing);
        let others: Vec<TransactionId> = others.copied().collect();
        let others = tx.shown_now(target.account, &others).await?.into_iter();
        let entered = others.filter(|(origin, _)| *origin == TransactionOrigin::Manual);
        never.extend(entered.map(|(_, one)| one.transaction));
    }
    let listers: Vec<(TransactionId, bool)> = listing
        .into_iter()
        .filter(|lister| *lister != target.id)
        .map(|lister| (lister, asking.contains(&lister) || never.contains(&lister)))
        .collect();
    let inherited: Vec<TransactionId> = duplicate
        .duplicate_candidates
        .iter()
        .copied()
        .filter(|candidate| *candidate != target.id && !never.contains(candidate))
        .collect();
    for source in &duplicate.sources {
        tx.attach_source(source.id, target.id).await?;
    }
    if target.origin == TransactionOrigin::Manual && !duplicate.sources.is_empty() {
        // What it was told apart from isn't the purchase of its first record either.
        tx.answers_are_about_records(target.id).await?;
        answered.push(duplicate.id);
    }
    // So do the records held since their provider account was unbound from it.
    tx.follow_merge(duplicate.id, target.id).await?;
    tx.take_on_hold(target.id, duplicate.id).await?;
    // Deleting it forgets every question it was in.
    tx.delete_transaction(duplicate.id).await?;
    let mut kept_apart = tx.kept_apart_from(target.id).await?;
    kept_apart.retain(|other| !answered.contains(other));
    tx.add_duplicate_candidates(target.id, &inherited).await?;
    for (lister, only_loses) in &listers {
        if !only_loses {
            tx.add_duplicate_candidates(*lister, &[target.id]).await?;
        }
    }
    if let Some(others) = listed(&kept_apart) {
        changes = changes.set("kept_apart_from", others);
    }
    let merged = tx.get_transaction(target.id).await?;
    if merged.duplicate_candidates != target.duplicate_candidates {
        changes = changes.change(
            "duplicate_candidates",
            listed(&target.duplicate_candidates),
            listed(&merged.duplicate_candidates),
        );
    }
    let was_flagged = target.flags.contains(&TransactionFlag::PossibleDuplicate);
    let flagged = !merged.duplicate_candidates.is_empty();
    if flagged != was_flagged {
        tx.set_flag(target.id, TransactionFlag::PossibleDuplicate, flagged)
            .await?;
        changes = changes.change("possible_duplicate", was_flagged, flagged);
    }
    Ok((changes, listers))
}

/// Merges `duplicate`, as it is now, into `target` for `by`: see [`Ledger::merge`], which
/// checks first that they may be merged, and what the target then shows. `changes` is what
/// is known of the target's. The caller looks again at what ends with it.
///
/// # Errors
///
/// Storage failures.
pub(crate) async fn absorb(
    tx: &mut StoreTx,
    now: Timestamp,
    by: &AuditActor,
    target: &TransactionRecord,
    duplicate: &TransactionRecord,
    changes: AuditChanges,
) -> Result<(), LedgerError> {
    let entry = |action: &str, id: TransactionId, changes: AuditChanges| AuditEntry {
        actor: by.clone(),
        action: action.to_owned(),
        entity_type: "transaction".to_owned(),
        entity_id: id.to_string(),
        changes,
    };
    let discarded = merged_away(duplicate, target.id)?;
    let (changes, listers) = delete_into(tx, target, duplicate, changes).await?;
    tx.append_audit(now, &entry("transaction.merged", duplicate.id, discarded))
        .await?;
    tx.append_audit(now, &entry("transaction.merge", target.id, changes))
        .await?;
    for (lister, only_loses) in listers {
        if only_loses {
            drop_candidate(tx, now, by, lister, duplicate.id).await?;
            continue;
        }
        let replaced = AuditChanges::new().change("duplicate_candidate", duplicate.id, target.id);
        let replaced = entry("transaction.candidate_replaced", lister, replaced);
        tx.append_audit(now, &replaced).await?;
    }
    drop_stale_candidates(tx, now, by, target.id, &[]).await?;
    Ok(())
}

/// The versions a merge was decided on, each compared only if given.
#[derive(Debug, Clone, Default)]
pub struct MergedRevisions {
    pub target: Option<Revision>,
    pub duplicate: Option<Revision>,
}

impl Ledger {
    /// Merges `duplicate` into `target`: the duplicate's source records
    /// move to the target and the duplicate is deleted (see the module
    /// documentation for what the target keeps). The target's
    /// `PossibleDuplicate` flag clears when it has no candidate left. The one
    /// returned is the one kept: `duplicate` if only that one was entered by hand.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] when either transaction is unknown or in a
    /// hidden account; [`LedgerError::Denied`] without write access to
    /// either account; [`LedgerError::BeyondArea`] for a token without `everything` when
    /// neither lists the other as a possible duplicate; [`LedgerError::Invalid`] when such a
    /// token discards without both revisions, for the same transaction
    /// twice, transactions of different accounts, two manual ones, or two
    /// that each hold a posted record of the same connection (distinct
    /// purchases), unless its bank never listed the two side by side, or
    /// someone was asked about them and it didn't list both in one answer since;
    /// [`LedgerError::Conflict`] (`merge_conflict`) when the duplicate has
    /// user state and `discard_duplicate_state` is false, when `target` has and
    /// only `duplicate` was entered by hand, or a transfer link
    /// whose other leg the actor can't write; storage failures.
    pub async fn merge(
        &self,
        actor: &Actor,
        target: TransactionId,
        duplicate: TransactionId,
        discard_duplicate_state: bool,
    ) -> Result<TransactionView, LedgerError> {
        let any = MergedRevisions::default();
        self.merge_as_read(actor, target, duplicate, discard_duplicate_state, &any)
            .await
    }

    /// [`Ledger::merge`], but only while the two are still the revisions `expected`, where
    /// given: agreeing to discard what one held says nothing of what a person wrote on it since.
    ///
    /// # Errors
    ///
    /// [`LedgerError::ChangedSince`] naming the first that is another; those of
    /// [`Ledger::merge`].
    pub async fn merge_as_read(
        &self,
        actor: &Actor,
        target: TransactionId,
        duplicate: TransactionId,
        discard_duplicate_state: bool,
        expected: &MergedRevisions,
    ) -> Result<TransactionView, LedgerError> {
        let access = self.access.resolve(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let target = tx.get_transaction(target).await?;
        authorize_account_change(actor, &access, target.account, WriteArea::Review)?;
        if target.id == duplicate {
            return Err(LedgerError::Invalid(MERGE_SELF));
        }
        let duplicate = tx.get_transaction(duplicate).await?;
        authorize_account_change(actor, &access, duplicate.account, WriteArea::Review)?;
        check_revision(&mut tx, &access, &target, expected.target.as_ref()).await?;
        check_revision(&mut tx, &access, &duplicate, expected.duplicate.as_ref()).await?;
        if target.account != duplicate.account {
            return Err(LedgerError::Invalid(MERGE_ACROSS_ACCOUNTS));
        }
        let manual = TransactionOrigin::Manual;
        if target.origin == manual && duplicate.origin == manual {
            return Err(LedgerError::Invalid(MERGE_NOT_IMPORTED));
        }
        let flagged = target.duplicate_candidates.contains(&duplicate.id)
            || duplicate.duplicate_candidates.contains(&target.id);
        // The area answers the questions coffer asks, as they stand under this lock. Merging any
        // other pair removes a purchase nobody doubted.
        if authorize_account(actor, &access, target.account, AccountLevel::Write).is_err() {
            merge_by_area(flagged, discard_duplicate_state, expected)?;
        }
        // One un-merged or dismissed by mistake can be merged as when it was asked about.
        let asked = flagged || tx.told_apart_from(target.id).await?.contains(&duplicate.id);
        let question = if asked {
            Question::Asked
        } else {
            Question::Never
        };
        let (one, other) = (&target.sources, &duplicate.sources);
        if reported_as_two(&mut tx, one, other, &[], question).await? {
            return Err(LedgerError::Invalid(MERGE_REPORTED_APART));
        }
        // When only one was entered by hand it survives, whichever way it is asked.
        let turned = duplicate.entered_by_hand && !target.entered_by_hand;
        let (target, duplicate) = if turned {
            (duplicate, target)
        } else {
            (target, duplicate)
        };
        // Turned, what the caller agreed to discard is what stays: that is no word about the
        // other one's.
        if duplicate.is_someones() && (turned || !discard_duplicate_state) {
            let conflict = if turned {
                MERGE_INTO_ENTERED
            } else if duplicate.user_state().is_empty() {
                MERGE_DROPS_ENTRY
            } else {
                MERGE_CONFLICT
            };
            return Err(LedgerError::Conflict(ProblemCode::MergeConflict, conflict));
        }
        if let Some(side) = &duplicate.transfer_link {
            discard_in_merge(&mut tx, now, actor, &access, side, target.id).await?;
        }

        // What was asked about with either may be left to another once they are one: a question
        // about the one may be answered for the other.
        let mut looked_at = vec![target.id];
        for side in [&target, &duplicate] {
            looked_at.extend(&side.duplicate_candidates);
            looked_at.extend(tx.listed_as_candidate(side.id).await?);
        }
        looked_at.retain(|one| *one != duplicate.id);
        let moved: Vec<String> = duplicate.sources.iter().map(|s| s.id.to_string()).collect();
        let mut changes = AuditChanges::new()
            .set("merged", duplicate.id)
            .set("sources", moved.join(","));
        let first_record = target.origin == manual && !duplicate.sources.is_empty();
        if first_record {
            changes = hold_records(&mut tx, target.id, changes).await?;
        }
        let shows = if first_record || (target.pending && !duplicate.pending) {
            Some(imported_fields(&duplicate))
        } else {
            last_line(&mut tx, &target, &duplicate).await?
        };
        if let Some(fields) = shows {
            let by = attribution(actor, now);
            changes = apply_imported_fields(&mut tx, &target, &fields, changes, &by).await?;
        }

        // It holds a record again, as when a sync attaches one.
        if target.flags.contains(&TransactionFlag::SourceRemoved) && !duplicate.sources.is_empty() {
            tx.set_flag(target.id, TransactionFlag::SourceRemoved, false)
                .await?;
            changes = changes.change("source_removed", true, false);
        }

        changes = carry_unseen_links(&mut tx, &access, &duplicate, target.id, changes).await?;

        let told = tx.kept_apart(target.account, &[]).await?;
        absorb(&mut tx, now, &actor.into(), &target, &duplicate, changes).await?;
        // Either side's record names the account; a side someone wrote on may have none left.
        let held = duplicate.sources.first().or(target.sources.first());
        if let Some(source) = held {
            look_again(&mut tx, now, source, told, &looked_at).await?;
        }
        let record = tx.get_transaction(target.id).await?;
        let view = view_in_tx(&mut tx, &access, &record).await?;
        tx.commit().await?;
        Ok(view)
    }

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
        tx.attach_source(source, created.id).await?;
        tx.note_statement_unmerge(source, created.id).await?;
        forget_renamed(&mut tx, moving, &remaining).await?;
        tx.keep_apart(current.id, &[created.id]).await?;
        let changes = AuditChanges::new()
            .unset("source", source)
            .set("unmerged_into", created.id);
        let by = attribution(actor, now);
        let changes = match kept_fields {
            Some(fields) => apply_imported_fields(&mut tx, &current, &fields, changes, &by).await?,
            None => return_to_person(&mut tx, &current, &apart, changes, &by).await?,
        };
        tx.forget_hold(current.id).await?;

        let created_changes = AuditChanges::new()
            .set("unmerged_from", current.id)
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
            .set(
                "buyer",
                fields
                    .buyer
                    .as_ref()
                    .map(coffer_domain::transactions::Buyer::as_str),
            )
            .set("source", source);
        audit(
            &mut tx,
            now,
            actor,
            "transaction.unmerge",
            "transaction",
            current.id,
            changes,
        )
        .await?;
        audit(
            &mut tx,
            now,
            actor,
            "transaction.unmerged",
            "transaction",
            created.id,
            created_changes,
        )
        .await?;
        look_again(&mut tx, now, moving, told, &[current.id, created.id]).await?;
        let record = tx.get_transaction(created.id).await?;
        let view = view_in_tx(&mut tx, &access, &record).await?;
        complete_created(&mut tx, slot, &view).await?;
        tx.commit().await?;
        Ok(view)
    }

    /// Clears a transaction's `PossibleDuplicate` flag and forgets its
    /// candidates, each remembered as another purchase; a candidate that
    /// lists it back forgets it too, its own flag clearing when no candidate
    /// is left. If one of them was entered by hand, each side is asked about at once
    /// with the next nearest it wasn't told apart from. A transaction neither flagged
    /// nor listing candidates is returned as it is, and nothing is recorded.
    ///
    /// `answered` are the candidates the person was shown, in any order: they answer that
    /// question and no other. When each was told apart already, as by the same request sent
    /// before, the transaction is returned as it is.
    ///
    /// # Errors
    ///
    /// [`LedgerError::NotFound`] for an unknown transaction or one in a
    /// hidden account; [`LedgerError::Denied`] without write access to its
    /// account; [`LedgerError::Conflict`] when `answered` are others than its
    /// candidates; storage failures.
    pub async fn dismiss_duplicate(
        &self,
        actor: &Actor,
        transaction: TransactionId,
        answered: &[TransactionId],
    ) -> Result<TransactionView, LedgerError> {
        let access = self.access.resolve(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let current = tx.get_transaction(transaction).await?;
        authorize_account_change(actor, &access, current.account, WriteArea::Review)?;
        let named: BTreeSet<TransactionId> = answered.iter().copied().collect();
        if named != current.duplicate_candidates.iter().copied().collect() {
            let apart = tx.told_apart_from(current.id).await?;
            if named.is_empty() || !named.iter().all(|one| apart.contains(one)) {
                return Err(LedgerError::Conflict(ProblemCode::Conflict, ASKED_ANEW));
            }
            return view_in_tx(&mut tx, &access, &current).await;
        }
        let flagged = current.flags.contains(&TransactionFlag::PossibleDuplicate);
        let mut changes = AuditChanges::new();
        if let Some(candidates) = listed(&current.duplicate_candidates) {
            tx.clear_duplicate_candidates(current.id).await?;
            tx.keep_apart(current.id, &current.duplicate_candidates)
                .await?;
            changes = changes.unset("duplicate_candidates", candidates);
        }
        if flagged {
            tx.set_flag(current.id, TransactionFlag::PossibleDuplicate, false)
                .await?;
            changes = changes.change("possible_duplicate", true, false);
        }
        if changes.is_empty() {
            return view_in_tx(&mut tx, &access, &current).await;
        }
        // A dismissed candidate that lists this transaction back is not its
        // duplicate either.
        let mut mutual = Vec::new();
        for candidate in &current.duplicate_candidates {
            if tx
                .get_transaction(*candidate)
                .await?
                .duplicate_candidates
                .contains(&current.id)
            {
                mutual.push(*candidate);
            }
        }
        audit(
            &mut tx,
            now,
            actor,
            "transaction.dismiss_duplicate",
            "transaction",
            current.id,
            changes,
        )
        .await?;
        for candidate in mutual {
            drop_candidate(&mut tx, now, &actor.into(), candidate, current.id).await?;
        }
        // Each side may be the same purchase as another, the next nearest.
        let mut sides = vec![current.id];
        sides.extend(&current.duplicate_candidates);
        let by = apply::sync_actor();
        ask_about_entered(&mut tx, now, &by, current.account, &sides, &[]).await?;
        let record = tx.get_transaction(current.id).await?;
        let view = view_in_tx(&mut tx, &access, &record).await?;
        tx.commit().await?;
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use coffer_domain::ids::{ConnectionId, ProviderAccountId, SourceRecordId, TransactionId};
    use coffer_domain::transactions::Description;
    use coffer_store::{ImportedFields, SourceRecord};
    use jiff::Timestamp;
    use jiff::civil::date;

    use super::{listed, representative};

    fn source(connection: ConnectionId, pending: bool, seen: i64, amount: i64) -> SourceRecord {
        SourceRecord {
            id: SourceRecordId::new(),
            connection,
            provider_account: ProviderAccountId::new(),
            provider_txn_id: "p".into(),
            replaces: None,
            dated_in: None,
            transacted_in: None,
            currency: None,
            took_hold: false,
            transaction: None,
            fields: ImportedFields {
                posted_on: date(2026, 10, 10),
                transacted_on: None,
                pending,
                amount_minor: amount,
                description: Description::parse("SHOP").unwrap(),
                payee: None,
                memo: None,
                buyer: None,
            },
            amount_raw: amount.to_string(),
            fingerprint: String::new(),
            fingerprint_version: 1,
            first_seen_at: Timestamp::from_second(seen).unwrap(),
            last_seen_at: Timestamp::from_second(seen).unwrap(),
        }
    }

    #[test]
    fn representative_prefers_posted_then_latest_seen() {
        let connection = ConnectionId::new();
        let old_posted = source(connection, false, 1, -1);
        let new_pending = source(connection, true, 9, -2);
        let new_posted = source(connection, false, 5, -3);
        assert_eq!(
            representative(&[&old_posted, &new_pending, &new_posted]).map(|f| f.amount_minor),
            Some(-3)
        );
        assert_eq!(
            representative(&[&new_pending]).map(|f| f.amount_minor),
            Some(-2)
        );
        assert_eq!(representative(&[]), None);
    }

    #[test]
    fn listed_ids_are_comma_separated_or_none() {
        let (a, b) = (TransactionId::new(), TransactionId::new());
        assert_eq!(listed(&[]), None);
        assert_eq!(listed(&[a, b]), Some(format!("{a},{b}")));
    }
}
