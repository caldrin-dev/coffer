//! A posted record that a bank listing by windows leaves out, and the same purchase under a new
//! id (spec §8.4, M8). A posted record left out never counts as gone: the answer may be short, and
//! the new record another purchase. So both stay and a person is asked, each purchase in one
//! question at most.
//!
//! A bank that gives every record a new id at once would double months of history and ask about
//! each. That one case is certain, so there each new record joins the transaction it had: see
//! [`Apply::join_renamed`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::matching::{
    DATE_TOLERANCE_DAYS, Incoming, Replaced, Shown, pair_by_hand, words_of,
};
use coffer_store::{AccountRecord, CandidateRow, SourceRecord};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::kept_apart::Pairs;
use super::matching::Unplaced;
use super::{Apply, Record};
use crate::canonical::side_by_side::listed_by_windows;
use crate::sync::SyncError;

/// The fewest purchases, no two of one amount and description, that have to come back under new
/// ids together to be known as a renaming. Fewer are few questions.
const FEWEST_RENAMED: usize = 5;

/// What the answer being applied lists that coffer knew before.
#[derive(Debug, Default)]
pub(super) struct Listed {
    /// It is an answer: a binding only places what was held.
    answered: bool,
    /// When the record known longest of those listed was first seen.
    known_since: Option<Timestamp>,
    /// The known records listed in a form that can't be used: they aren't left out.
    unread: HashSet<SourceRecordId>,
}

/// When the connection first and last listed a transaction.
#[derive(Debug, Clone, Copy)]
struct Sighted {
    first: Timestamp,
    last: Timestamp,
}

impl Sighted {
    /// Whether it was last listed before `other` first was.
    fn gone_before(self, other: Self) -> bool {
        self.last < other.first
    }

    /// Whether it was first listed before `other`, and one of them left out later while the
    /// other was still listed. Nothing says that an answer listed both: the bank may have
    /// gone back to an id.
    fn swapped_with(self, other: Self) -> bool {
        self.first < other.first && self.last != other.last && !self.gone_before(other)
    }
}

impl Apply<'_> {
    /// Notes the known records among those `present` in the answer that `records` leaves out.
    pub(super) async fn note_unread(
        &mut self,
        present: &HashSet<String>,
        records: &[Record],
    ) -> Result<(), SyncError> {
        self.listed.answered = true;
        let read: HashSet<&str> = records.iter().map(|one| one.provider_id.as_str()).collect();
        for id in present.iter().filter(|id| !read.contains(id.as_str())) {
            if let Some(known) = self.tx.find_source(self.connection, id).await? {
                self.note_listed(known.first_seen_at);
                self.listed.unread.insert(known.id);
            }
        }
        Ok(())
    }

    fn note_listed(&mut self, first_seen: Timestamp) {
        let since = self.listed.known_since;
        self.listed.known_since = Some(since.map_or(first_seen, |since| since.min(first_seen)));
    }

    /// Ends the questions that the answer settles: those about two it lists both of. `known` are
    /// the records it lists that were known, and stored as it lists them by now.
    pub(super) async fn settle_listed_together(
        &mut self,
        known: &[SourceRecord],
    ) -> Result<(), SyncError> {
        for one in known {
            self.note_listed(one.first_seen_at);
        }
        let listed: Vec<TransactionId> = known.iter().filter_map(|one| one.transaction).collect();
        let asking = self.tx.listing_as_candidates(&listed).await?;
        let listed: HashSet<TransactionId> = listed.into_iter().collect();
        for (asked_about, asking) in asking {
            if asking.iter().any(|one| listed.contains(one)) {
                self.drop_stale_candidates(asked_about).await?;
            }
        }
        Ok(())
    }

    /// When the connection listed the transaction of `row`, if it posted it and lists each of its
    /// records in a form that can be used, or none.
    fn sighted(&self, row: &CandidateRow) -> Option<Sighted> {
        let own = row.sources.iter();
        let own: Vec<&SourceRecord> = own
            .filter(|one| one.connection == self.connection)
            .collect();
        if own.iter().any(|one| self.listed.unread.contains(&one.id)) {
            return None;
        }
        Some(Sighted {
            first: own.iter().map(|one| one.first_seen_at).min()?,
            last: own.iter().map(|one| one.last_seen_at).max()?,
        })
    }

    /// Has each record of `incoming` join the transaction it had, when the bank has given
    /// new ids to all it lists. That is certain when all of this holds:
    ///
    /// - no record listed was already known when those left out were last listed;
    /// - each has exactly the day, amount and description of the one left out, and as many
    ///   are new as are left out;
    /// - they are [`FEWEST_RENAMED`] different purchases at least.
    ///
    /// Purchases made anew would have to repeat each of those left out. Nothing is removed: the
    /// transaction holds both records, and un-merging takes one out.
    pub(super) async fn join_renamed(
        &mut self,
        new: &[Unplaced],
        incoming: &mut [Incoming],
        rows: &HashMap<TransactionId, CandidateRow>,
    ) -> Result<(), SyncError> {
        if !self.listed.answered {
            return Ok(());
        }
        let mut lost: BTreeMap<(Date, i64, &str), Vec<TransactionId>> = BTreeMap::new();
        for row in rows.values() {
            let Some(sighted) = self.sighted(row) else {
                continue;
            };
            let known_since = self.listed.known_since;
            if sighted.last >= self.now || known_since.is_some_and(|since| since <= sighted.last) {
                continue;
            }
            let own = row
                .sources
                .iter()
                .filter(|one| one.provider_account == self.provider_account && !one.fields.pending);
            if let Some(latest) = own.max_by_key(|one| (one.first_seen_at, one.id)) {
                let fields = &latest.fields;
                let purchase = (
                    fields.posted_on,
                    fields.amount_minor,
                    fields.description.as_str(),
                );
                lost.entry(purchase).or_default().push(row.transaction);
            }
        }
        let mut found: BTreeMap<(Date, i64, &str), Vec<usize>> = BTreeMap::new();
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
        found.retain(|purchase, places| {
            lost.get(purchase)
                .is_some_and(|lost| lost.len() == places.len())
        });
        let different: BTreeSet<(i64, &str)> = found
            .keys()
            .map(|(_, amount, words)| (*amount, *words))
            .collect();
        if different.len() < FEWEST_RENAMED
            || !listed_by_windows(self.tx, &BTreeSet::from([self.provider_account])).await?
        {
            return Ok(());
        }
        for (purchase, mut places) in found {
            places.sort_by(|&a, &b| incoming[a].id.cmp(&incoming[b].id));
            let mut had = lost.remove(&purchase).unwrap_or_default();
            had.sort_unstable();
            for (place, transaction) in places.into_iter().zip(had) {
                incoming[place].replaces = Some(Replaced::Transaction(transaction));
            }
        }
        Ok(())
    }

    /// Asks about each transaction created that may be one the connection had stopped listing
    /// before it first listed this one: of its amount, within the tolerated days, whatever its
    /// words. They are paired one for one. One already asked about, or told apart from one the
    /// connection listed since, is only asked about again with a purchase just like it: else
    /// each day's coffee would be asked about with one coffee left out.
    pub(super) async fn ask_about_relisted(
        &mut self,
        account: &AccountRecord,
    ) -> Result<(), SyncError> {
        let days = || self.created.iter().map(|one| one.posted_on);
        let (Some(earliest), Some(latest)) = (days().min(), days().max()) else {
            return Ok(());
        };
        if !listed_by_windows(self.tx, &BTreeSet::from([self.provider_account])).await? {
            return Ok(());
        }
        let created: HashSet<TransactionId> =
            self.created.iter().map(|one| one.transaction).collect();
        let amounts: BTreeSet<i64> = self.created.iter().map(|one| one.amount_minor).collect();
        let amounts: Vec<i64> = amounts.into_iter().collect();
        let around = Span::new().days(DATE_TOLERANCE_DAYS);
        let from = earliest.saturating_sub(around);
        let to = latest.saturating_add(around);
        let rows = self
            .tx
            .match_candidates_of(account.id, from, to, &amounts)
            .await?;
        let known: HashMap<TransactionId, (&CandidateRow, Sighted)> = rows
            .iter()
            .filter_map(|row| Some((row.transaction, (row, self.sighted(row)?))))
            .collect();
        let came = known.iter().filter(|(id, _)| created.contains(id));
        let Some(came) = came.map(|(_, (_, sighted))| sighted.first).max() else {
            return Ok(());
        };
        let mut lost = Vec::new();
        for (row, sighted) in known.values() {
            let own = row.sources.iter();
            let own = own.filter(|one| one.connection == self.connection);
            // None created is listed for the first time after `came`.
            if sighted.first < came
                && own.clone().any(|one| !one.fields.pending)
                && listed_by_windows(self.tx, &own.map(|one| one.provider_account).collect())
                    .await?
            {
                lost.push(*row);
            }
        }
        if lost.is_empty() {
            return Ok(());
        }
        let apart = Pairs::new(&self.standing(account).await?);
        let lost_ids: HashSet<TransactionId> = lost.iter().map(|row| row.transaction).collect();
        let both: Vec<TransactionId> = lost_ids.union(&created).copied().collect();
        let current = self.tx.transactions_by_id(&both).await?;
        let asking = self.tx.listing_as_candidates(&both).await?;
        let asks = |id: &TransactionId| {
            let listed = current.get(id).map(|one| &one.duplicate_candidates);
            let asking = asking.get(id).into_iter().flatten();
            listed.into_iter().flatten().chain(asking).copied()
        };
        let asked: HashSet<TransactionId> = lost_ids
            .iter()
            .filter(|id| {
                asks(id)
                    .chain(apart.of(**id))
                    .any(|one| known.contains_key(&one))
            })
            .copied()
            .collect();
        let shown = |row: &CandidateRow, changed: bool| Shown {
            transaction: row.transaction,
            posted_on: row.posted_on,
            amount_minor: row.amount_minor,
            words: words_of([row.description.as_str()]),
            changed,
        };
        // M6 may have asked about one already, as with a pending record.
        let new: Vec<Shown> = known
            .values()
            .filter(|(row, _)| created.contains(&row.transaction))
            .filter(|(row, _)| !asks(&row.transaction).any(|one| lost_ids.contains(&one)))
            .map(|(row, _)| shown(row, true))
            .collect();
        let lost: Vec<Shown> = lost.into_iter().map(|row| shown(row, false)).collect();
        let pairs = pair_by_hand(&new, &lost, |new, lost| {
            let ((row, came), (other, gone)) = (known[&new], known[&lost]);
            let alike = row.posted_on == other.posted_on && row.description == other.description;
            let same_day = row.posted_on == other.posted_on;
            let may_be_one = gone.gone_before(came) || (same_day && gone.swapped_with(came));
            new == lost
                || !may_be_one
                || apart.of(new).any(|one| one == lost)
                || (asked.contains(&lost) && !alike)
        });
        for (new, lost) in pairs {
            self.flag_apart(new, [lost].into_iter()).await?;
        }
        Ok(())
    }
}
