//! A bank listing by windows that gives everything a new id at once (spec §8.4, M8). Asking would
//! be one question for each purchase of months of history, so there, and only there, new records
//! join the transactions they had without a person: see [`Apply::join_renamed`].
//!
//! It stays a guess. Two ids in one answer are two purchases, there as anywhere, so an answer that
//! lists both undoes the join: [`Apply::part_listed_together`] in a sync, and
//! [`Apply::part_held_together`] while the provider account is unbound. A record that joined
//! this way names the one it was taken for ([`SourceRecord::replaces`]), as none of a bank that
//! lists by windows does by itself. What a person joins names nothing, and is never undone.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::matching::{DATE_TOLERANCE_DAYS, Incoming, Replaced};
use coffer_store::{AccountRecord, CandidateRow, SourceRecord, StoreError};
use jiff::Span;
use jiff::civil::Date;

use super::matching::Unplaced;
use super::regrouping::Changed;
use super::{Apply, Record, latest_of_owner, sync_actor};
use crate::canonical::orders::attach_source;
use crate::canonical::side_by_side::listed_by_windows;
use crate::sync::SyncError;

/// The fewest purchases, no two of one amount and description, that have to come back under new
/// ids together to be known as a renaming. Fewer are few questions.
const FEWEST_RENAMED: usize = 5;

/// The fewest days they have to be of: two people can buy the same few things on one day.
const FEWEST_DAYS: usize = 2;

/// What has to be exactly the same: the day, the amount and the description.
type Purchase<'a> = (Date, i64, &'a str);

/// A new record, by its place among those of the answer, that is one coffer knew.
pub(super) struct Renamed {
    pub(super) place: usize,
    pub(super) transaction: TransactionId,
    /// The provider's id of the record it was.
    pub(super) was: String,
}

/// Records to take out of the transaction of `from`, which was listed beside the first of them.
struct Parting {
    from: SourceRecord,
    records: Vec<SourceRecord>,
}

fn purchase_of(source: &SourceRecord) -> Purchase<'_> {
    let fields = &source.fields;
    (
        fields.posted_on,
        fields.amount_minor,
        fields.description.as_str(),
    )
}

/// Those of `lost` that `found` brings back, by the place of each in the answer. None unless each
/// one lost is found again and they are enough to be no chance. Where more came than were lost,
/// one is new money, and which one is for a person to say.
fn all_back(
    lost: BTreeMap<Purchase<'_>, Vec<(TransactionId, &str)>>,
    found: &BTreeMap<Purchase<'_>, Vec<usize>>,
) -> Vec<Renamed> {
    let mut certain = Vec::new();
    for (purchase, had) in lost {
        let places = found.get(&purchase).map_or(&[][..], Vec::as_slice);
        match places.len().cmp(&had.len()) {
            Ordering::Less => return Vec::new(),
            Ordering::Equal => certain.push((purchase, had, places)),
            Ordering::Greater => {}
        }
    }
    let purchases = || certain.iter().map(|(purchase, ..)| *purchase);
    let different: BTreeSet<_> = purchases()
        .map(|(_, amount, words)| (amount, words))
        .collect();
    let days: BTreeSet<Date> = purchases().map(|(day, ..)| day).collect();
    if different.len() < FEWEST_RENAMED || days.len() < FEWEST_DAYS {
        return Vec::new();
    }
    let mut renamed = Vec::new();
    for (_, mut had, places) in certain {
        had.sort_unstable();
        let pairs = places.iter().zip(had);
        renamed.extend(pairs.map(|(&place, (transaction, was))| Renamed {
            place,
            transaction,
            was: was.to_owned(),
        }));
    }
    renamed
}

/// What to part of the records `own` of one provider account, now that one answer listed those in
/// `listed`: each that was taken for another of them, with those since taken for it.
fn to_part(own: &[SourceRecord], listed: &HashSet<SourceRecordId>) -> Vec<Parting> {
    let posted = own.iter().filter(|one| !one.fields.pending);
    let by_name: HashMap<&str, &SourceRecord> = posted
        .map(|one| (one.provider_txn_id.as_str(), one))
        .collect();
    // Each and those it was taken for, the nearest first. No longer than there are records, so a
    // name that led back to itself would end.
    let line = |one: &'_ SourceRecord| -> Vec<&SourceRecord> {
        let start = by_name.get(one.provider_txn_id.as_str()).copied();
        std::iter::successors(start, |one| by_name.get(one.replaces.as_deref()?).copied())
            .take(own.len())
            .collect()
    };
    let mut parted: BTreeMap<SourceRecordId, Parting> = BTreeMap::new();
    for one in own.iter().filter(|one| listed.contains(&one.id)) {
        let line = line(one);
        let earlier = line.iter().skip(1).position(|one| listed.contains(&one.id));
        if let Some(before) = earlier {
            parted.entry(line[before].id).or_insert_with(|| Parting {
                from: line[before + 1].clone(),
                records: Vec::new(),
            });
        }
    }
    if parted.is_empty() {
        return Vec::new();
    }
    for one in own {
        let first = line(one)
            .into_iter()
            .find(|one| parted.contains_key(&one.id));
        if let Some(parting) = first.and_then(|first| parted.get_mut(&first.id)) {
            parting.records.push(one.clone());
        }
    }
    parted.into_values().collect()
}

impl Apply<'_> {
    /// The record that says when this provider account last listed the transaction of `row` as
    /// posted.
    pub(super) fn last_listed<'r>(&self, row: &'r CandidateRow) -> Option<&'r SourceRecord> {
        let own = row.sources.iter();
        own.filter(|one| one.provider_account == self.provider_account && !one.fields.pending)
            .max_by_key(|one| (one.last_seen_at, one.first_seen_at, one.id))
    }

    /// The purchases among `rows` that the answer covers and leaves out, by what they are. `None`
    /// if a record it lists was known when one of them was last listed.
    fn left_out<'r>(
        &self,
        rows: impl Iterator<Item = &'r CandidateRow>,
    ) -> Option<BTreeMap<Purchase<'r>, Vec<(TransactionId, &'r str)>>> {
        let mut lost: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for row in rows {
            let Some(listing) = self.last_listed(row) else {
                continue;
            };
            if listing.last_seen_at >= self.now
                || row.sources.iter().any(|one| self.listed.is_unread(one))
                || !self.listed.covered(listing, self.now)
            {
                continue;
            }
            if self.listed.knew_at(listing.last_seen_at) {
                return None;
            }
            lost.entry(purchase_of(listing))
                .or_default()
                .push((row.transaction, listing.provider_txn_id.as_str()));
        }
        Some(lost)
    }

    /// The record an old id of this bank account last posted in `row`, if this provider account
    /// has none there: another one of the connection, unbound since with its history kept.
    pub(super) fn replaced_listing<'r>(&self, row: &'r CandidateRow) -> Option<&'r SourceRecord> {
        let mut sources = row.sources.iter();
        if sources.any(|one| one.provider_account == self.provider_account) {
            return None;
        }
        let sources = row.sources.iter();
        sources
            .filter(|one| one.connection == self.connection && !one.fields.pending)
            .max_by_key(|one| (one.last_seen_at, one.first_seen_at, one.id))
    }

    /// Has the records of `incoming` join the purchases of the account's old id, where the bank
    /// evidently lists its history again under the new one: [`FEWEST_RENAMED`] different
    /// purchases at least, of [`FEWEST_DAYS`] days, come back with exactly the day, amount and
    /// description. Then each such one joins, one for one, and one more than there were is new.
    ///
    /// Unlike [`Apply::join_renamed`], one that doesn't come back calls nothing off: a person
    /// said that the two are one bank account. What isn't exact, or without that evidence
    /// anything alike, is asked about.
    pub(super) fn join_replaced(
        &self,
        new: &[Unplaced],
        incoming: &mut [Incoming],
        rows: &HashMap<TransactionId, CandidateRow>,
    ) {
        let mut had: BTreeMap<Purchase<'_>, Vec<TransactionId>> = BTreeMap::new();
        for row in rows.values() {
            if let Some(listing) = self.replaced_listing(row) {
                let alike = had.entry(purchase_of(listing)).or_default();
                alike.push(row.transaction);
            }
        }
        if had.is_empty() {
            return;
        }
        let mut found: BTreeMap<Purchase<'_>, Vec<usize>> = BTreeMap::new();
        for (place, one) in new.iter().enumerate() {
            let fields = &one.record.fields;
            if !fields.pending && incoming[place].replaces.is_none() && one.apart.is_empty() {
                let words = fields.description.as_str();
                let purchase = (fields.posted_on, fields.amount_minor, words);
                found.entry(purchase).or_default().push(place);
            }
        }
        let mut pairs = Vec::new();
        let mut different = BTreeSet::new();
        let mut days = BTreeSet::new();
        for (purchase, mut places) in found {
            let Some(transactions) = had.get_mut(&purchase) else {
                continue;
            };
            let (day, amount, words) = purchase;
            days.insert(day);
            different.insert((amount, words));
            transactions.sort_unstable();
            places.sort_by(|&a, &b| incoming[a].id.cmp(&incoming[b].id));
            pairs.extend(places.into_iter().zip(transactions.iter().copied()));
        }
        if different.len() < FEWEST_RENAMED || days.len() < FEWEST_DAYS {
            return;
        }
        for (place, transaction) in pairs {
            incoming[place].replaces = Some(Replaced::Transaction(transaction));
        }
    }

    /// Has each record of `incoming` join the transaction it had, when the bank has given
    /// new ids to all it lists. That is taken as certain when all of this holds:
    ///
    /// - each posted record coffer knew of the days the answer covers is left out of it, and a
    ///   new one has exactly its day, amount and description, one for one;
    /// - no record listed was already known when those left out were last listed;
    /// - they are [`FEWEST_RENAMED`] different purchases at least, of [`FEWEST_DAYS`] days.
    ///
    /// Purchases made anew would have to repeat each one there was. Nothing is removed: the
    /// transaction holds both records, and un-merging takes one out. `rows` are the
    /// transactions around the new records. Returns those that join.
    pub(super) async fn join_renamed(
        &mut self,
        account: &AccountRecord,
        new: &[Unplaced],
        incoming: &mut [Incoming],
        rows: &HashMap<TransactionId, CandidateRow>,
    ) -> Result<Vec<Renamed>, SyncError> {
        let Some(from) = self.listed.covered_from() else {
            return Ok(Vec::new());
        };
        let mut found: BTreeMap<Purchase<'_>, Vec<usize>> = BTreeMap::new();
        for (place, one) in new.iter().enumerate() {
            let fields = &one.record.fields;
            if !fields.pending && incoming[place].replaces.is_none() {
                let purchase = (
                    fields.posted_on,
                    fields.amount_minor,
                    fields.description.as_str(),
                );
                found.entry(purchase).or_default().push(place);
            }
        }
        for places in found.values_mut() {
            places.sort_by(|&a, &b| incoming[a].id.cmp(&incoming[b].id));
        }
        // Those around say no to nearly every sync: only then is all it covers read.
        let near = self.left_out(rows.values());
        if near.is_none_or(|lost| all_back(lost, &found).is_empty())
            || !listed_by_windows(self.tx, &BTreeSet::from([self.provider_account])).await?
        {
            return Ok(Vec::new());
        }
        let from = from.saturating_sub(Span::new().days(DATE_TOLERANCE_DAYS));
        let covered = self
            .tx
            .match_candidates(account.id, from, Date::MAX)
            .await?;
        let renamed = self
            .left_out(covered.iter())
            .map_or_else(Vec::new, |lost| all_back(lost, &found));
        for one in &renamed {
            incoming[one.place].replaces = Some(Replaced::Transaction(one.transaction));
        }
        Ok(renamed)
    }

    /// Undoes each join of [`Apply::join_renamed`] that the answer contradicts by listing both
    /// ids. `known` are the records it lists that were known, and stored as it lists them by now.
    /// The transaction there was keeps all that a person did to it, and the record taken for
    /// another gets one of its own.
    pub(super) async fn part_listed_together(
        &mut self,
        account: &AccountRecord,
        known: &[SourceRecord],
    ) -> Result<(), SyncError> {
        let naming = known.iter().filter(|one| one.replaces.is_some());
        let naming: BTreeSet<TransactionId> = naming.filter_map(|one| one.transaction).collect();
        let mut listed: HashMap<TransactionId, HashSet<SourceRecordId>> = HashMap::new();
        for one in known {
            if let Some(transaction) = one.transaction.filter(|one| naming.contains(one)) {
                listed.entry(transaction).or_default().insert(one.id);
            }
        }
        listed.retain(|_, listed| listed.len() > 1);
        if listed.is_empty()
            || !listed_by_windows(self.tx, &BTreeSet::from([self.provider_account])).await?
        {
            return Ok(());
        }
        let ids: Vec<TransactionId> = listed.keys().copied().collect();
        let mut transactions = self.tx.transactions_by_id(&ids).await?;
        for id in naming {
            let Some(listed) = listed.get(&id) else {
                continue;
            };
            let current = transactions.remove(&id).ok_or(StoreError::NotFound)?;
            let own = current.sources.iter();
            let own = own.filter(|one| one.provider_account == self.provider_account);
            let own: Vec<SourceRecord> = own.cloned().collect();
            let mut gone: HashSet<SourceRecordId> = HashSet::new();
            for Parting { records, .. } in to_part(&own, listed) {
                gone.extend(records.iter().map(|one| one.id));
                self.give_its_own(account, &records).await?;
            }
            if gone.is_empty() {
                continue;
            }
            self.touched.insert(id);
            let sources: Vec<String> = gone.iter().map(ToString::to_string).collect();
            let changes = AuditChanges::new().unset("source", sources.join(","));
            self.audit("transaction.detach_source", id, changes).await?;
            let left = current.sources.iter();
            let left: Vec<SourceRecord> = left
                .filter(|one| !gone.contains(&one.id))
                .cloned()
                .collect();
            let live = self.live_sources(&left).await?;
            if let Some(says) = latest_of_owner(&live) {
                self.update_imported_fields(&current, &says.fields, super::Shows::Another)
                    .await?;
            }
        }
        Ok(())
    }

    /// Makes `records`, which were in another's transaction, one of their own.
    async fn give_its_own(
        &mut self,
        account: &AccountRecord,
        records: &[SourceRecord],
    ) -> Result<(), SyncError> {
        self.forget_join(records).await?;
        let Some(shown) = records.iter().max_by_key(|one| (one.first_seen_at, one.id)) else {
            return Ok(());
        };
        let record = Record::from_held(shown.clone());
        let created = self.create(account, &record, Some(shown.id), &[]).await?;
        for one in records.iter().filter(|one| one.id != shown.id) {
            attach_source(self.tx, self.now, &sync_actor(), one.id, created).await?;
        }
        self.created.push(Changed {
            transaction: created,
            amount_minor: shown.fields.amount_minor,
            posted_on: shown.fields.posted_on,
        });
        Ok(())
    }

    /// The first of `records` to come, which the others were taken for, no longer names what it
    /// was taken for, and none has anything from there.
    async fn forget_join(&mut self, records: &[SourceRecord]) -> Result<(), SyncError> {
        let ids: HashSet<&str> = records
            .iter()
            .map(|one| one.provider_txn_id.as_str())
            .collect();
        for one in records {
            let named = one.replaces.as_deref();
            if named.is_some_and(|named| !ids.contains(named)) {
                self.tx.forget_renamed(one.id).await?;
            }
        }
        let all: Vec<SourceRecordId> = records.iter().map(|one| one.id).collect();
        Ok(self.tx.part_renamed(&all).await?)
    }

    /// The same as [`Apply::part_listed_together`] for the held records `known`: the one taken
    /// for another goes back to no transaction, and a bind places it as new.
    pub(super) async fn part_held_together(
        &mut self,
        known: &[SourceRecord],
    ) -> Result<(), SyncError> {
        if known.iter().all(|one| one.replaces.is_none())
            || !listed_by_windows(self.tx, &BTreeSet::from([self.provider_account])).await?
        {
            return Ok(());
        }
        let listed: HashSet<SourceRecordId> = known.iter().map(|one| one.id).collect();
        let held = self.tx.held_sources(self.provider_account).await?;
        for Parting { from, records } in to_part(&held, &listed) {
            self.forget_join(&records).await?;
            // What the other one showed since goes with it.
            self.tx.show_when_back(from.id).await?;
        }
        Ok(())
    }
}
