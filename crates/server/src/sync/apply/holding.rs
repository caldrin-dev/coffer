//! What a provider account that feeds no account reports: its records are held until it is
//! bound (spec §8.4). One that is a later form of a held one takes its place, so that the
//! binding puts it back in the transaction that one left.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::{AccountId, ProviderAccountId, SourceRecordId, TransactionId};
use coffer_domain::matching::{
    ByLooks, Candidate, Placement, Replaced, Reported, description_key, place,
};
use coffer_store::{AccountRecord, ProviderAccountRecord, SourceRecord, StoreTx};
use jiff::Timestamp;

use super::kept_apart::look_again_without;
use super::matching::incoming;
use super::{Apply, RECORD_MOVED, Record};
use crate::sync::SyncError;

/// A record held for the first time.
struct New {
    source: SourceRecordId,
    record: Record,
}

/// `holds` by purchase, the latest listing of each last. Those of one amount that left one
/// transaction are one: a bank that lists a hold under a new id leaves both there.
fn purchases<'s>(
    holds: &[&'s SourceRecord],
    left: &HashMap<SourceRecordId, TransactionId>,
) -> Vec<Vec<&'s SourceRecord>> {
    let mut alone = Vec::new();
    let mut together: BTreeMap<(TransactionId, i64), Vec<&SourceRecord>> = BTreeMap::new();
    for &hold in holds {
        match left.get(&hold.id) {
            Some(&transaction) => together
                .entry((transaction, hold.fields.amount_minor))
                .or_default()
                .push(hold),
            None => alone.push(vec![hold]),
        }
    }
    for listings in together.values_mut() {
        listings.sort_by_key(|hold| (hold.first_seen_at, hold.id));
    }
    alone.extend(together.into_values());
    alone
}

/// The transactions the records `gone` of `provider_account`, unbound and about to lose them,
/// had left: an answer about one of them that waited for its record ends with it.
pub(super) async fn left_by(
    tx: &mut StoreTx,
    provider_account: ProviderAccountId,
    gone: &[SourceRecord],
) -> Result<BTreeSet<TransactionId>, SyncError> {
    if gone.is_empty() {
        return Ok(BTreeSet::new());
    }
    let left = tx.left_transactions(provider_account).await?;
    let gone = gone.iter();
    Ok(gone.filter_map(|one| left.get(&one.id).copied()).collect())
}

/// Looks again at the transactions `left`, by [`left_by`], once the records are gone, in the
/// account each is in.
pub(super) async fn look_again_where_left(
    tx: &mut StoreTx,
    now: Timestamp,
    provider_account: &ProviderAccountRecord,
    left: BTreeSet<TransactionId>,
) -> Result<(), SyncError> {
    let left: Vec<TransactionId> = left.into_iter().collect();
    let mut places: BTreeMap<AccountId, Vec<TransactionId>> = BTreeMap::new();
    for (one, account) in tx.accounts_of_transactions(&left).await? {
        places.entry(account).or_default().push(one);
    }
    for (account, left) in places {
        let fed = ProviderAccountRecord {
            account: Some(account),
            ..provider_account.clone()
        };
        look_again_without(tx, now, &fed, (Vec::new(), None), &left).await?;
    }
    Ok(())
}

impl Apply<'_> {
    /// Keeps the records of an unbound provider account, without a transaction. `vanished`
    /// are those this fetch takes back, still there.
    pub(super) async fn hold_all(
        &mut self,
        records: Vec<Record>,
        vanished: &BTreeMap<SourceRecordId, SourceRecord>,
    ) -> Result<(), SyncError> {
        let mut new = Vec::new();
        let mut known = Vec::new();
        for record in records {
            new.extend(self.hold(record, &mut known).await?);
        }
        self.part_held_together(&known).await?;
        self.leave_as_posted(&new, vanished).await
    }

    /// Keeps one, and returns it if it is new. One that isn't goes to `known`, as it was.
    async fn hold(
        &mut self,
        mut record: Record,
        known: &mut Vec<SourceRecord>,
    ) -> Result<Option<New>, SyncError> {
        let existing = self
            .tx
            .find_source(self.connection, &record.provider_id)
            .await?;
        let Some(mut existing) = existing else {
            let source = self.insert_source(&record, None).await?;
            let relisted = self.relisted.get(&record.provider_id);
            // Under a name that is refused it still leaves what the hold left: its name counts
            // once it is bound, and the hold may be gone by then.
            let relisted = relisted.filter(|one| !one.bills.is_empty());
            if let Some(bills) = relisted.map(|one| one.bills.clone()) {
                // Of several, matching says where it goes once it is bound.
                if let [bill] = bills[..] {
                    self.succeeded.insert(bill);
                    self.leave_as(bill, source).await?;
                }
            } else if let Some(named) = record.replaces.as_deref() {
                self.leave_as_named(source, named).await?;
            }
            self.report.held += 1;
            return Ok(Some(New { source, record }));
        };
        let elsewhere = existing.provider_account != self.provider_account;
        if elsewhere && !self.is_replaced(existing.provider_account).await? {
            return Err(SyncError::Invalid(RECORD_MOVED));
        }
        if existing.transaction.is_some() {
            // History that stayed when the binding ended: it goes on from what the bank says
            // then once this one is bound to that account.
            self.tx.sight_source(existing.id, self.now).await?;
            return Ok(None);
        }
        if elsewhere {
            let own = self.provider_account;
            self.tx.rehome_source(existing.id, own).await?;
            existing.provider_account = own;
        }
        record.keep_known_date(&existing);
        self.tx
            .update_source(existing.id, record.update(self.now))
            .await?;
        if existing.fields != record.fields {
            self.tx.show_when_back(existing.id).await?;
        }
        known.push(existing);
        Ok(None)
    }

    /// Whether `other`, of the same connection, is an old id of this provider account's bank
    /// account, as far as anyone can tell: it feeds nothing, and the bank had stopped listing it
    /// when it last listed this one. Two that it lists together are two bank accounts.
    async fn is_replaced(&mut self, other: ProviderAccountId) -> Result<bool, SyncError> {
        let other = self.tx.get_provider_account(other).await?;
        let own = self.tx.get_provider_account(self.provider_account).await?;
        Ok(other.account.is_none() && other.last_seen_at < own.last_seen_at)
    }

    /// `known`, stored under another provider account, is listed under this one, which feeds
    /// `account`: it is this one's from now on, and stays in the transaction it is in.
    ///
    /// # Errors
    ///
    /// [`SyncError::Invalid`] when the other isn't an old id of this one, or its transaction is
    /// in another account; storage failures.
    pub(super) async fn rehome(
        &mut self,
        account: &AccountRecord,
        mut known: SourceRecord,
    ) -> Result<SourceRecord, SyncError> {
        if !self.is_replaced(known.provider_account).await? {
            return Err(SyncError::Invalid(RECORD_MOVED));
        }
        if let Some(transaction) = known.transaction {
            if self.tx.get_transaction(transaction).await?.account != account.id {
                return Err(SyncError::Invalid(RECORD_MOVED));
            }
            let changes = AuditChanges::new().set("source", known.id).change(
                "provider_account",
                known.provider_account,
                self.provider_account,
            );
            self.audit("transaction.move_source", transaction, changes)
                .await?;
            self.touched.insert(transaction);
        } else {
            self.tx.leave_behind(known.id).await?;
        }
        self.tx
            .rehome_source(known.id, self.provider_account)
            .await?;
        known.provider_account = self.provider_account;
        Ok(known)
    }

    /// `source`, a new held record, says it replaces the one its provider calls `named`: if
    /// that is held too, it left the same transaction.
    async fn leave_as_named(
        &mut self,
        source: SourceRecordId,
        named: &str,
    ) -> Result<(), SyncError> {
        let earlier = self.tx.find_source(self.connection, named).await?;
        if let Some(earlier) = earlier
            && earlier.provider_account == self.provider_account
            && earlier.id != source
        {
            self.succeeded.insert(earlier.id);
            self.leave_as(earlier.id, source).await?;
        }
        Ok(())
    }

    /// Whether another record is known to stand for the purchase of the held `source`: one of
    /// this fetch, a hold or not, took its place, or a posted one of this connection is in the
    /// transaction it left, or left it too.
    pub(super) async fn is_succeeded_while_held(
        &mut self,
        source: SourceRecordId,
    ) -> Result<bool, SyncError> {
        if self.succeeded.contains(&source) {
            return Ok(true);
        }
        Ok(self.tx.is_posted_where_left(source).await?)
    }

    /// `source` left the transaction `earlier` left, unless another record that is still
    /// reported does already. Several replacing one record are several purchases.
    async fn leave_as(
        &mut self,
        earlier: SourceRecordId,
        source: SourceRecordId,
    ) -> Result<(), SyncError> {
        let others = self.tx.left_with(earlier).await?;
        if others.iter().all(|other| self.is_vanished(other)) {
            self.tx.leave_as(earlier, source).await?;
        }
        Ok(())
    }

    /// Each of `new` that names nothing but fits a hold among `vanished`, by the rules of a
    /// bound account's fetch, left what that hold left. What someone told apart from another
    /// purchase is no guess's to give.
    async fn leave_as_posted(
        &mut self,
        new: &[New],
        vanished: &BTreeMap<SourceRecordId, SourceRecord>,
    ) -> Result<(), SyncError> {
        let holds = vanished.values().filter(|source| source.fields.pending);
        let holds: Vec<&SourceRecord> = holds.collect();
        let currency = new.first().and_then(|one| one.record.currency);
        if holds.is_empty() || new.is_empty() {
            return Ok(());
        }
        let left = self.tx.left_transactions(self.provider_account).await?;
        let apart = self.tx.told_apart_from_any().await?;
        // Each hold stands for the transaction it was, which may be gone: those nobody wrote
        // on count too, or a record that fits two would seem to fit one.
        let stands_for = |hold: &SourceRecord| TransactionId::from_uuid(hold.id.as_uuid());
        let purchases = purchases(&holds, &left);
        let latest = purchases.iter().filter_map(|listings| listings.last());
        let candidates: Vec<Candidate> = latest
            .filter(|hold| hold.currency == currency)
            .map(|hold| Candidate {
                transaction: stands_for(hold),
                posted_on: hold.fields.posted_on,
                amount_minor: hold.fields.amount_minor,
                description_key: description_key(hold.fields.description.as_str()),
                own_key: None,
                own_form: Reported::Nothing,
                own_hold_posted: false,
                own_hold: true,
                orphaned: false,
                reported: Reported::Nothing,
                apart_from_lost: Vec::new(),
                by_looks: if left.get(&hold.id).is_some_and(|one| apart.contains(one)) {
                    ByLooks::Asks
                } else {
                    ByLooks::Joins
                },
            })
            .collect();
        let named = |record: &Record| {
            let named = record.replaces.as_deref()?;
            let hold = holds.iter().find(|hold| hold.provider_txn_id == named)?;
            Some(Replaced::Transaction(stands_for(hold)))
        };
        let records: Vec<_> = new
            .iter()
            .map(|one| incoming(&one.record, named(&one.record)))
            .collect();
        for ((one, record), placed) in new.iter().zip(&records).zip(place(&records, &candidates)) {
            let Placement::Join(found) = placed else {
                continue;
            };
            let listings = purchases.iter().find(|listings| {
                let latest = listings.last();
                latest.is_some_and(|hold| stands_for(hold) == found)
            });
            let Some([earlier @ .., hold]) = listings.map(Vec::as_slice) else {
                continue;
            };
            if record.replaces.is_some() {
                continue;
            }
            self.succeeded.extend(earlier.iter().map(|one| one.id));
            self.succeeded.insert(hold.id);
            if left.contains_key(&hold.id) {
                self.leave_as(hold.id, one.source).await?;
            } else {
                self.tx.parted_like(hold.id, one.source).await?;
            }
        }
        Ok(())
    }
}
