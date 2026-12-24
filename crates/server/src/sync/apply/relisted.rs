//! A posted record that a bank listing by windows leaves out, and the same purchase under a new
//! id (spec §8.4, M8). A posted record left out never counts as gone: the answer may be short, and
//! the new record another purchase. So both stay and a person is asked, each purchase in one
//! question at most.
//!
//! An answer says nothing of the days it doesn't cover, so nothing of those days is left out of it.
//!
//! A bank that gives every record a new id at once would double months of history and ask about
//! each: that one case is in [`super::renamed`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::matching::{
    DATE_TOLERANCE_DAYS, MOST_CANDIDATES, Shown, pair_by_hand, words_of,
};
use coffer_store::{AccountRecord, CandidateRow, SourceRecord};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::kept_apart::Pairs;
use super::{Apply, Coverage, Record};
use crate::canonical::by_hand::ask;
use crate::canonical::side_by_side::listed_by_windows;
use crate::sync::SyncError;
use crate::sync::dating::Zones;

/// What the answers being applied list that coffer knew before, and the days they cover.
#[derive(Debug, Default)]
pub(super) struct Listed {
    covers: Covers,
    /// When the record known longest of those listed was first seen.
    known_since: Option<Timestamp>,
    /// The known records listed in a form that can't be used: they aren't left out.
    unread: HashSet<SourceRecordId>,
}

/// From which day on an answer says what there is.
#[derive(Debug)]
enum Covers {
    /// The one answer of a sync, whose first midnight and the stored days are read in the zones.
    Answer { from: Date, zones: Option<Zones> },
    /// Those that brought the held records of a binding, by when. Nothing keeps their first day,
    /// but each went back to the earliest record it is known to have listed.
    Held(BTreeMap<Timestamp, Date>),
}

impl Default for Covers {
    fn default() -> Self {
        Self::Held(BTreeMap::new())
    }
}

impl Listed {
    /// The first day the answer of a sync covers; `None` for a binding, or an answer with changes
    /// only.
    pub(super) fn covered_from(&self) -> Option<Date> {
        match &self.covers {
            Covers::Answer { from, .. } => Some(*from),
            Covers::Held(_) => None,
        }
    }

    /// Whether the answer that came at `at` covers the day of `source`.
    pub(super) fn covered(&self, source: &SourceRecord, at: Timestamp) -> bool {
        let day = source.fields.posted_on;
        match &self.covers {
            Covers::Answer { from, zones } => {
                let precedes = |zones: &Zones| zones.may_precede_window(source, *from);
                day >= *from && !zones.as_ref().is_some_and(precedes)
            }
            Covers::Held(answers) => answers.get(&at).is_some_and(|from| day >= *from),
        }
    }

    pub(super) fn is_unread(&self, source: &SourceRecord) -> bool {
        self.unread.contains(&source.id)
    }

    /// Whether a record the answer lists was known at `at` already.
    pub(super) fn knew_at(&self, at: Timestamp) -> bool {
        self.known_since.is_some_and(|since| since <= at)
    }

    fn note(&mut self, first_seen: Timestamp) {
        let since = self.known_since;
        self.known_since = Some(since.map_or(first_seen, |since| since.min(first_seen)));
    }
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
    /// Notes the days the answer covers, and the known records among those `present` in it that
    /// `records` leaves out.
    pub(super) async fn note_answer(
        &mut self,
        (coverage, zones): (Coverage, Option<&Zones>),
        present: &HashSet<String>,
        records: &[Record],
    ) -> Result<(), SyncError> {
        if let Coverage::Window { start: from }
        | Coverage::HeardWindow {
            covered_from: from, ..
        } = coverage
        {
            let zones = zones.cloned();
            self.listed.covers = Covers::Answer { from, zones };
        }
        let read: HashSet<&str> = records.iter().map(|one| one.provider_id.as_str()).collect();
        for id in present.iter().filter(|id| !read.contains(id.as_str())) {
            if let Some(known) = self.tx.find_source(self.connection, id).await? {
                self.listed.note(known.first_seen_at);
                self.listed.unread.insert(known.id);
            }
        }
        Ok(())
    }

    /// Notes what the answers that brought `held` cover.
    pub(super) fn note_held(&mut self, held: &[SourceRecord]) {
        let mut answers: BTreeMap<Timestamp, Date> = BTreeMap::new();
        for one in held {
            let day = one.fields.posted_on;
            for at in [one.first_seen_at, one.last_seen_at] {
                let from = answers.entry(at).or_insert(day);
                *from = day.min(*from);
            }
        }
        self.listed.covers = Covers::Held(answers);
    }

    /// Ends the questions that the answer settles: those about two it lists both of. `known` are
    /// the records it lists that were known, and stored as it lists them by now.
    pub(super) async fn settle_listed_together(
        &mut self,
        known: &[SourceRecord],
    ) -> Result<(), SyncError> {
        for one in known {
            self.listed.note(one.first_seen_at);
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
        if own.iter().any(|one| self.listed.is_unread(one)) {
            return None;
        }
        Some(Sighted {
            first: own.iter().map(|one| one.first_seen_at).min()?,
            last: own.iter().map(|one| one.last_seen_at).max()?,
        })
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
        // None created is listed for the first time after `came`. The answers are about this provider
        // account, so they leave out only what it posted.
        let lost = known
            .values()
            .filter(|(row, sighted)| sighted.first < came && self.last_listed(row).is_some());
        let lost: Vec<&CandidateRow> = lost.map(|(row, _)| *row).collect();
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
            let listing = self.last_listed(other);
            new == lost
                || !may_be_one
                || !listing.is_some_and(|one| self.listed.covered(one, came.first))
                || apart.of(new).any(|one| one == lost)
                || (asked.contains(&lost) && !alike)
        });
        // All at once: a bank that renames some of years of them asks about as many. None of the
        // pairs is asked about yet, either way.
        let has_room = |id: &TransactionId| {
            let one = current.get(id);
            one.is_some_and(|one| one.duplicate_candidates.len() < MOST_CANDIDATES)
        };
        let pairs: Vec<_> = pairs.into_iter().filter(|(new, _)| has_room(new)).collect();
        let flagged = ask(self.tx, self.now, &super::sync_actor(), account.id, &pairs).await?;
        self.report.possible_duplicates += flagged;
        Ok(())
    }
}
