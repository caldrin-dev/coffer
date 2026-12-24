//! What the new records of an apply may belong to (spec §8.4): where the record each says it
//! replaces is, and the account's transactions around them, as `coffer_domain::matching` reads
//! them. The fetch's own records are those of its provider account: another one of the same
//! connection is another id the bank gave this account, unbound since with its history kept.

use std::collections::{HashMap, HashSet};

use coffer_domain::ids::TransactionId;
use coffer_domain::matching::{
    ByLooks, Candidate, DATE_TOLERANCE_DAYS, Replaced, Reported, description_key,
};
use coffer_store::{AccountRecord, CandidateRow, SourceRecord};
use jiff::Span;
use jiff::civil::Date;

use super::Apply;
use super::kept_apart::Pairs;
use super::matching::Unplaced;
use crate::sync::SyncError;

const DATE_OUT_OF_RANGE: &str = "a posting date is out of range";

/// The account's transactions around a fetch's records.
pub(super) struct Around {
    pub(super) rows: HashMap<TransactionId, CandidateRow>,
    pub(super) candidates: Vec<Candidate>,
}

fn form_of<'s>(records: impl Iterator<Item = &'s SourceRecord>) -> Reported {
    let (pending, posted): (Vec<_>, Vec<_>) = records.partition(|source| source.fields.pending);
    match (pending.is_empty(), posted.is_empty()) {
        (true, true) => Reported::Nothing,
        (false, true) => Reported::Pending,
        (true, false) => Reported::Posted,
        (false, false) => Reported::Both,
    }
}

impl Apply<'_> {
    /// For each of `new`, where the record it says it replaces is: in the same
    /// fetch, or stored in a transaction that no other record of this
    /// provider account is still in. One parted from a record of the account goes to that one's
    /// in the same way. A name says nothing where someone said the two are two purchases, nor
    /// where they said it of a bill this fetch takes back (see [`super::kept_apart::Relisted`]).
    pub(super) async fn named_replacements(
        &mut self,
        new: &[Unplaced],
    ) -> Result<Vec<Option<Replaced>>, SyncError> {
        let by_id: HashMap<&str, &Unplaced> = new
            .iter()
            .map(|one| (one.record.provider_id.as_str(), one))
            .collect();
        // Read once for all: a binding may bring years of them back together.
        let together: Vec<TransactionId> = new.iter().filter_map(|one| one.together).collect();
        let mut together = self.tx.transactions_by_id(&together).await?;
        together.retain(|_, one| {
            let mut sources = one.sources.iter();
            sources.all(|source| source.provider_account != self.provider_account)
        });
        let mut found = Vec::with_capacity(new.len());
        for one in new {
            if let Some(place) = one.together.filter(|place| together.contains_key(place)) {
                found.push(Some(Replaced::Transaction(place)));
                continue;
            }
            let named = one.record.replaces.as_deref();
            let Some(named) = named.filter(|_| !self.only_its_name_is_refused(&one.record)) else {
                found.push(None);
                continue;
            };
            if let Some(other) = by_id.get(named) {
                let one_purchase = !one.told_apart_from(other);
                found.push(one_purchase.then(|| Replaced::Record(named.to_owned())));
                continue;
            }
            let source = self.tx.find_source(self.connection, named).await?;
            let transaction = match source {
                Some(source) if source.provider_account == self.provider_account => source
                    .transaction
                    .map(|transaction| (source.id, transaction)),
                _ => None,
            };
            let Some((named, transaction)) = transaction else {
                found.push(None);
                continue;
            };
            let sources = self.tx.sources_of(transaction).await?;
            let free = !sources.iter().any(|source| {
                source.id != named
                    && source.provider_account == self.provider_account
                    && !self.is_vanished(&source.id)
            });
            let joins = free && !one.apart.contains(&transaction);
            found.push(joins.then_some(Replaced::Transaction(transaction)));
        }
        Ok(found)
    }

    /// The account's imported transactions near the days from `first` to `last`.
    pub(super) async fn around(
        &mut self,
        account: &AccountRecord,
        first: Date,
        last: Date,
    ) -> Result<Around, SyncError> {
        let tolerance = Span::new().days(DATE_TOLERANCE_DAYS);
        let from = first
            .checked_sub(tolerance)
            .map_err(|_| SyncError::Invalid(DATE_OUT_OF_RANGE))?;
        let to = last
            .checked_add(tolerance)
            .map_err(|_| SyncError::Invalid(DATE_OUT_OF_RANGE))?;
        let rows = self.tx.match_candidates(account.id, from, to).await?;
        let pairs = Pairs::new(&self.told);
        let own = self.provider_account;
        let waiting = self.tx.waiting_for_others(own, account.id).await?;
        let without = rows.iter().filter(|row| self.lost_its_record(row));
        let without: HashSet<TransactionId> = without.map(|row| row.transaction).collect();
        let candidates = rows.iter().map(|row| {
            let apart = pairs.of(row.transaction);
            let apart = apart.filter(|one| without.contains(one));
            let apart = apart.filter(|_| !without.contains(&row.transaction));
            // The bank words each day's coffee alike: what only looks like one of its old id's
            // may be the next day's, and would go into it unseen.
            let of_old_id = self.replaced_listing(row).is_some();
            let by_looks = if of_old_id || waiting.contains(&row.transaction) {
                ByLooks::Asks
            } else {
                self.by_looks(Some(&row.transaction))
            };
            self.candidate(row, apart.collect(), by_looks)
        });
        let candidates = candidates.collect();
        let rows = rows.into_iter().map(|row| (row.transaction, row)).collect();
        Ok(Around { rows, candidates })
    }

    /// Whether all that this provider account reported of it is gone, or all that anyone did.
    fn lost_its_record(&self, row: &CandidateRow) -> bool {
        let own = row.sources.iter();
        let mut own = own.filter(|one| one.provider_account == self.provider_account);
        match own.next() {
            None => row.sources.is_empty(),
            Some(first) => self.is_vanished(&first.id) && own.all(|one| self.is_vanished(&one.id)),
        }
    }

    fn candidate(
        &self,
        row: &CandidateRow,
        apart_from_lost: Vec<TransactionId>,
        by_looks: ByLooks,
    ) -> Candidate {
        let own = |source: &&SourceRecord| source.provider_account == self.provider_account;
        let vanished = |source: &&SourceRecord| self.is_vanished(&source.id);
        let live = || row.sources.iter().filter(|source| !vanished(source));
        let last_own = row
            .sources
            .iter()
            .filter(|source| own(source) && vanished(source))
            .max_by_key(|source| (source.first_seen_at, source.id));
        let own_form = form_of(live().filter(own));
        let live_own = own_form != Reported::Nothing;
        // Every record it has came after it, so it was made for one that is gone: a hold, or
        // a posted one that came back under a new id.
        let own_hold_posted = row.began_as_hold
            && own_form == Reported::Posted
            && row.sources.iter().all(|source| {
                let after_it = source.took_hold || row.created_at < source.first_seen_at;
                own(&source) && after_it
            });
        Candidate {
            transaction: row.transaction,
            posted_on: row.posted_on,
            amount_minor: row.amount_minor,
            description_key: description_key(row.description.as_str()),
            own_key: last_own
                .map(|source| description_key(source.fields.description.as_str()))
                .filter(|key| !key.is_empty()),
            own_form,
            own_hold_posted,
            own_hold: !live_own
                && row.pending
                && row.sources.iter().all(|source| source.fields.pending)
                && (last_own.is_some() || row.sources.is_empty()),
            orphaned: row.sources.is_empty(),
            reported: form_of(live()),
            apart_from_lost,
            by_looks,
        }
    }
}
