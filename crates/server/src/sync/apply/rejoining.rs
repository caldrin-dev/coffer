//! The held records of a provider account just bound (spec §8.4). Those that left a
//! transaction when it was unbound come before any matching:
//!
//! 1. That transaction is in the account: they go back to it, whatever their words.
//! 2. It is in another account and has no record: it moves here with everything entered on
//!    it, and they go back to it. Matching then says whether the purchase is here already: if
//!    so and a person touched only one of the two, that one takes the other's records; if
//!    they touched both, both stay, flagged.
//! 3. It is in another account and still has records, or is in another currency than this
//!    one: it stays, and they are placed as new.
//!
//! A binding that parts records of two provider accounts, the third case, remembers it: once
//! both are in one account again they are one purchase, whatever detour either took.
//!
//! A record in another currency than the account is none of these: it stays held.
//!
//! The others are placed as new, as on a first binding.
//!
//! No matching here undoes what a person told apart: a record that left a transaction told
//! apart from another joins nothing it only looks like, and nothing joins such a transaction
//! that way. What would have joined is flagged with it instead.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::ids::{AccountId, SourceRecordId, TransactionId};
use coffer_domain::matching::ByLooks;
use coffer_domain::orders::SetBy;
use coffer_domain::transactions::{TransactionFlag, TransactionOrigin};
use coffer_store::{
    AccountRecord, KeptApart, ProviderAccountRecord, SourceRecord, StoreError, StoreTx,
    TransactionRecord,
};
use jiff::Timestamp;

use super::kept_apart::look_again_without;
use super::matching::{Repriced, Unplaced};
use super::{Apply, ApplyReport, BINDING_MISMATCH, Record, latest_of_owner, sync_actor};
use crate::canonical::by_hand::hold_records;
use crate::canonical::orders::{MergedOrders, attach_source};
use crate::canonical::{drop_candidate, posted_by};
use crate::ledger::duplicates::absorb;
use crate::sync::SyncError;

const OTHER_LEG_HERE: &str = "a transaction that would move to this account is linked with one \
                              in it as a transfer: remove that link first";

/// A transaction of another account that moves here, and the records that left it.
pub(super) struct Moving {
    pub(super) transaction: TransactionRecord,
    records: Vec<SourceRecord>,
}

/// What moving transactions here changes in the account they were in.
struct OldAccount {
    /// Its answers before.
    told: Vec<KeptApart>,
    /// The transactions that asked about one that left.
    asked: Vec<TransactionId>,
}

/// Runs the held records of a provider account just bound to `account` through the rules
/// above and matching. `by` is who bound it: a move to another account is theirs, and so is
/// an answer it ends; the rest is audited as the sync's. A record in another currency than
/// `account`'s stays held and is only counted, and so does the transaction it left.
///
/// # Errors
///
/// [`SyncError::Invalid`] when `account` is not the provider account's
/// binding or a posting date is out of range; [`SyncError::Conflict`] when a transaction
/// would move to the account its transfer's other leg is in; storage failures.
pub async fn apply_held(
    tx: &mut StoreTx,
    now: Timestamp,
    by: &AuditActor,
    provider_account: ProviderAccountRecord,
    account: AccountRecord,
) -> Result<ApplyReport, SyncError> {
    if provider_account.account != Some(account.id) {
        return Err(SyncError::Invalid(BINDING_MISMATCH));
    }
    let held = tx.held_sources(provider_account.id).await?;
    let vanishing = HashSet::new();
    let mut apply = Apply::new(tx, now, &provider_account, &vanishing);
    apply.note_held(&held);
    let (held, other): (Vec<_>, Vec<_>) = held
        .into_iter()
        .partition(|source| source.currency == Some(account.currency));
    apply.report.other_currency = u32::try_from(other.len()).unwrap_or(u32::MAX);
    apply.told = apply.tx.kept_apart(account.id, &[]).await?;
    let (new, repriced) = apply.rejoin_or_move(&account, by, held).await?;
    let old = apply.move_here(&account, by, &new).await?;
    apply.place_new(&account, new, repriced).await?;
    let id = provider_account.id;
    apply.tx.answers_follow(id, account.id).await?;
    apply.ask_about_relisted(&account).await?;
    apply.flag_regroupable(&account).await?;
    let report = apply.report;
    for (old, OldAccount { told, asked }) in old {
        let fed = ProviderAccountRecord {
            account: Some(old),
            ..provider_account.clone()
        };
        look_again_without(tx, now, &fed, (told, None), &asked).await?;
    }
    Ok(report)
}

/// The record that says what a transaction of these shows: a posted one first, then the
/// latest.
fn latest(records: &[SourceRecord]) -> Option<&SourceRecord> {
    let latest = |one: &&SourceRecord| (!one.fields.pending, one.first_seen_at, one.id);
    records.iter().max_by_key(latest)
}

/// The one transaction `places` name. With more than one, matching says where the records
/// go: none of them is the right one for being first or oldest.
fn only_place<'a>(places: impl IntoIterator<Item = &'a TransactionId>) -> Option<TransactionId> {
    let mut places = places.into_iter();
    let first = places.next()?;
    places.all(|place| place == first).then_some(*first)
}

impl Apply<'_> {
    /// Whether what looks like `transaction`, or a record that left it, may join by that.
    pub(super) fn by_looks(&self, transaction: Option<&TransactionId>) -> ByLooks {
        if transaction.is_some_and(|one| self.ask_about.contains(one)) {
            ByLooks::Asks
        } else {
            ByLooks::Joins
        }
    }

    /// Puts back each of `held` whose transaction is in the account. Returns the rest, with
    /// the transactions to move here, and those that took another amount.
    async fn rejoin_or_move(
        &mut self,
        account: &AccountRecord,
        by: &AuditActor,
        held: Vec<SourceRecord>,
    ) -> Result<(Vec<Unplaced>, Vec<Repriced>), SyncError> {
        let own = self.provider_account;
        let left = self.tx.left_transactions(own).await?;
        self.tx.part_from_others(own, account.id).await?;
        let together = self.tx.places_of_parted(own, account.id).await?;
        let mut by_transaction: BTreeMap<TransactionId, Vec<SourceRecord>> = BTreeMap::new();
        // Read while every record is still held: a transaction someone said is another
        // purchase may be waiting for its own, and must not be taken for this one.
        let apart = self.tx.told_apart_from_held(self.provider_account).await?;
        let apart_from = |source: &SourceRecord| apart.get(&source.id).cloned().unwrap_or_default();
        self.ask_about = self.tx.told_apart_from_any().await?;
        let by_looks: HashMap<SourceRecordId, ByLooks> = held
            .iter()
            .map(|source| (source.id, self.by_looks(left.get(&source.id))))
            .collect();
        let as_new = |source: SourceRecord| Unplaced {
            left: left.get(&source.id).copied(),
            apart: apart_from(&source),
            by_looks: by_looks[&source.id],
            held: Some(source.id),
            moving: None,
            took_hold: source.took_hold,
            together: only_place(together.get(&source.id).into_iter().flatten()),
            record: Record::from_held(source),
        };
        let mut new = Vec::new();
        for source in held {
            match left.get(&source.id) {
                Some(transaction) => by_transaction.entry(*transaction).or_default().push(source),
                None => new.push(as_new(source)),
            }
        }
        let shown = self.tx.shown_when_left(self.provider_account).await?;
        // Read once for all: putting records back in one changes no other, but for the
        // questions about it that this may end.
        let ids: Vec<TransactionId> = by_transaction.keys().copied().collect();
        let mut transactions = self.tx.transactions_by_id(&ids).await?;
        let asked_about = self.tx.listing_as_candidates(&ids).await?;
        let links = transactions.values().filter_map(|one| one.transfer_link);
        let other_legs: Vec<TransactionId> = links.map(|link| link.other).collect();
        let accounts = self.tx.accounts_of_transactions(&other_legs).await?;
        let mut repriced = Vec::new();
        for (id, records) in by_transaction {
            let transaction = transactions.remove(&id).ok_or(StoreError::NotFound)?;
            if transaction.account == account.id {
                let posted = posted_by(&transaction.sources, &[]);
                if !posted.contains(&own) {
                    let asked_about = asked_about.contains_key(&id);
                    let back = self.rejoin(&transaction, &records, &shown, asked_about);
                    repriced.extend(back.await?);
                    self.report.rejoined += 1;
                    continue;
                }
            } else if transaction.sources.is_empty() && transaction.currency != account.currency {
                // Its records came again in this account's currency since: they are placed
                // as new, and it is left behind.
                for source in &records {
                    self.tx.leave_behind(source.id).await?;
                }
            } else if transaction.sources.is_empty()
                && let Some(says) = latest(&records)
            {
                if let Some(link) = &transaction.transfer_link {
                    let other = accounts.get(&link.other).ok_or(StoreError::NotFound)?;
                    if *other == account.id {
                        return Err(SyncError::Conflict(OTHER_LEG_HERE));
                    }
                }
                new.push(Unplaced {
                    record: Record::from_held(says.clone()),
                    held: Some(says.id),
                    left: Some(id),
                    took_hold: says.took_hold,
                    by_looks: by_looks[&says.id],
                    apart: records.iter().flat_map(apart_from).collect(),
                    together: only_place(
                        records
                            .iter()
                            .filter_map(|one| together.get(&one.id))
                            .flatten(),
                    ),
                    moving: Some(Box::new(Moving {
                        transaction,
                        records,
                    })),
                });
                continue;
            }
            for source in records {
                self.forget_merged_answers(by, id, source.id).await?;
                new.push(as_new(source));
            }
        }
        Ok((new, repriced))
    }

    /// `source` won't go back to `transaction`, which it left. Someone may have said it is
    /// another purchase than a record there and merged the two later: that answer is
    /// forgotten, and `by`, who bound the provider account, is who ends it.
    async fn forget_merged_answers(
        &mut self,
        by: &AuditActor,
        transaction: TransactionId,
        source: SourceRecordId,
    ) -> Result<(), SyncError> {
        let forgotten = self.tx.forget_answers_merged_since(source).await?;
        for (answer, others) in forgotten {
            let others: Vec<String> = others.iter().map(ToString::to_string).collect();
            let changes = AuditChanges::new()
                .unset("answer", answer)
                .unset("source", source)
                .unset("kept_apart_from", others.join(","));
            self.audit_by(by, "transaction.answer_forgotten", transaction, changes)
                .await?;
        }
        Ok(())
    }

    /// Puts `records` back in `current`, which they left. It shows what those in `shown` say
    /// where their connection owns the imported fields, as if they had never left. Returns it
    /// if that is another amount. `asked_about` says another transaction may list it as one it
    /// duplicates.
    async fn rejoin(
        &mut self,
        current: &TransactionRecord,
        records: &[SourceRecord],
        shown: &HashSet<SourceRecordId>,
        asked_about: bool,
    ) -> Result<Option<Repriced>, SyncError> {
        let own = self.provider_account;
        self.tx.take_back_hold(current.id, own).await?;
        for source in records {
            attach_source(self.tx, self.now, &sync_actor(), source.id, current.id).await?;
        }
        if current.sources.is_empty() {
            self.tx.answers_are_about_records(current.id).await?;
        }
        let ids: Vec<String> = records.iter().map(|one| one.id.to_string()).collect();
        let mut changes = AuditChanges::new()
            .set("source", ids.join(","))
            .set("provider_account", self.provider_account);
        // One entered by hand went back to what the person entered when these left it.
        let entered = current.origin == TransactionOrigin::Manual;
        if entered {
            changes = hold_records(self.tx, current.id, changes).await?;
        }
        let of_shown = records.iter();
        let of_shown = of_shown.filter(|one| entered || shown.contains(&one.id));
        let of_shown: Vec<SourceRecord> = of_shown.cloned().collect();
        let mut repriced = None;
        if let Some(says) = latest(&of_shown) {
            let sources: Vec<SourceRecord> =
                current.sources.iter().chain(records).cloned().collect();
            if self.owns_imported_fields(&sources).await? {
                // Since they left, it has shown another record, or was no payment any more.
                changes = self
                    .imported_changes(current, &says.fields, super::Shows::Another, changes)
                    .await?;
                if current.amount_minor != says.fields.amount_minor {
                    let record = Record::from_held(says.clone());
                    repriced = Some(Repriced::new(current.id, &record));
                }
            }
        }
        if current.flags.contains(&TransactionFlag::SourceRemoved) {
            self.tx
                .set_flag(current.id, TransactionFlag::SourceRemoved, false)
                .await?;
            changes = changes.change("source_removed", true, false);
        }
        self.audit("transaction.attach_source", current.id, changes)
            .await?;
        self.report.attached += u32::try_from(records.len()).unwrap_or(u32::MAX);
        self.touched.insert(current.id);
        // A binding holds the write lock for all it puts back, and few are asked about.
        if asked_about || !current.duplicate_candidates.is_empty() {
            self.drop_stale_candidates(current.id).await?;
        }
        Ok(repriced)
    }

    /// Moves here each transaction among `new` that comes from another account, with its
    /// records back. Its answers come too, those about a transaction that stays behind
    /// waiting unchanged, and the questions between two accounts are dropped.
    async fn move_here(
        &mut self,
        account: &AccountRecord,
        by: &AuditActor,
        new: &[Unplaced],
    ) -> Result<BTreeMap<AccountId, OldAccount>, SyncError> {
        let mut old: BTreeMap<AccountId, OldAccount> = BTreeMap::new();
        let moving: Vec<&Moving> = new.iter().filter_map(|one| one.moving.as_deref()).collect();
        if moving.is_empty() {
            return Ok(old);
        }
        let shown = self.tx.shown_when_left(self.provider_account).await?;
        for one in &moving {
            let from = one.transaction.account;
            if let Entry::Vacant(place) = old.entry(from) {
                let told = self.tx.kept_apart(from, &[]).await?;
                place.insert(OldAccount {
                    told,
                    asked: Vec::new(),
                });
            }
        }
        for one in &moving {
            let id = one.transaction.id;
            self.tx.move_transaction(id, account.id, self.now).await?;
            let changes =
                AuditChanges::new().change("account", one.transaction.account, account.id);
            self.audit_by(by, "transaction.move", id, changes).await?;
            self.report.moved += 1;
        }
        // Once all are here, so that a question between two of them stays.
        let ids: Vec<TransactionId> = moving.iter().map(|one| one.transaction.id).collect();
        let asked_by = self.tx.listing_as_candidates(&ids).await?;
        let asked = moving
            .iter()
            .flat_map(|one| &one.transaction.duplicate_candidates);
        let others: Vec<TransactionId> =
            asked.chain(asked_by.values().flatten()).copied().collect();
        let accounts = self.tx.accounts_of_transactions(&others).await?;
        for one in &moving {
            let id = one.transaction.id;
            let asks = one.transaction.duplicate_candidates.iter();
            let asks = asks.map(|other| (id, *other));
            let asked_by = asked_by.get(&id).into_iter().flatten();
            for (asking, other) in asks.chain(asked_by.map(|asking| (*asking, id))) {
                let away = if asking == id { other } else { asking };
                if *accounts.get(&away).ok_or(StoreError::NotFound)? == account.id {
                    continue;
                }
                drop_candidate(self.tx, self.now, by, asking, other).await?;
                if let Some(old) = old.get_mut(&one.transaction.account) {
                    old.asked.push(away);
                }
            }
        }
        let here = self.tx.transactions_by_id(&ids).await?;
        for one in &moving {
            let id = one.transaction.id;
            let current = here.get(&id).ok_or(StoreError::NotFound)?;
            let asked_about = asked_by.contains_key(&id);
            // Another amount needs no look of its own: its record is placed next.
            self.rejoin(current, &one.records, &shown, asked_about)
                .await?;
        }
        let id = self.provider_account;
        self.tx.answers_follow(id, account.id).await?;
        Ok(old)
    }

    /// `moved` came here, and matching says `found`, here already, is the same purchase. The
    /// one a person did nothing with goes into the other; flagged when they touched both, or
    /// when the orders of both can't be one list.
    /// Returns the transaction the moved records are in, and the one that is gone, if any.
    pub(super) async fn settle(
        &mut self,
        moved: TransactionId,
        found: TransactionId,
    ) -> Result<(TransactionId, Option<TransactionId>), SyncError> {
        let (moved_id, found_id) = (moved, found);
        let moved = self.tx.get_transaction(moved).await?;
        let found = self.tx.get_transaction(found).await?;
        let (kept, gone) = if !found.is_someones() {
            (moved, found)
        } else if !moved.is_someones() {
            (found, moved)
        } else {
            self.flag_apart(moved.id, [found.id].into_iter()).await?;
            return Ok((moved.id, None));
        };
        let orders = MergedOrders::read(self.tx, &kept, &gone, SetBy::Token, false).await?;
        let Ok(orders) = orders else {
            self.flag_apart(moved_id, [found_id].into_iter()).await?;
            return Ok((moved_id, None));
        };
        let sources: Vec<String> = gone.sources.iter().map(|one| one.id.to_string()).collect();
        let mut changes = AuditChanges::new()
            .set("merged", gone.id)
            .set("sources", sources.join(","));
        let all: Vec<SourceRecord> = kept.sources.iter().chain(&gone.sources).cloned().collect();
        let live = self.live_sources(&all).await?;
        if let Some(says) = latest_of_owner(&live) {
            changes = self
                .imported_changes(&kept, &says.fields, super::Shows::Another, changes)
                .await?;
        }
        if kept.flags.contains(&TransactionFlag::SourceRemoved) && !gone.sources.is_empty() {
            self.tx
                .set_flag(kept.id, TransactionFlag::SourceRemoved, false)
                .await?;
            changes = changes.change("source_removed", true, false);
        }
        let asking = self.tx.listed_as_candidate(gone.id).await?;
        let by = sync_actor();
        absorb(self.tx, self.now, &by, &kept, &gone, orders, changes).await?;
        // Whichever side listed the other, one asked about with `gone` may be left to another.
        self.touched.extend(asking);
        self.touched.extend(&gone.duplicate_candidates);
        self.touched.remove(&gone.id);
        self.touched.insert(kept.id);
        Ok((kept.id, Some(gone.id)))
    }

    async fn audit_by(
        &mut self,
        by: &AuditActor,
        action: &str,
        transaction: TransactionId,
        changes: AuditChanges,
    ) -> Result<(), SyncError> {
        let entry = AuditEntry {
            actor: by.clone(),
            action: action.to_owned(),
            entity_type: "transaction".to_owned(),
            entity_id: transaction.to_string(),
            changes,
        };
        self.tx.append_audit(self.now, &entry).await?;
        Ok(())
    }
}
