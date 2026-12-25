//! What the test notes for itself: what each file listed, which questions are open and what the
//! person told apart. None of it is read from what coffer keeps of that.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_store::TransactionRecord;

use super::bank::{Listed, Purchases, Says, recorded};
use super::questions::{Pair, pair, questions};

/// The number that a record's id ends with.
pub(super) fn numbered(id: &str) -> usize {
    id.rsplit_once(':').unwrap().1.parse().unwrap()
}

/// A purchase as it was when the person told it from another: the records it held, or without
/// any the one they entered by hand.
struct Side {
    entered: TransactionId,
    held: BTreeSet<SourceRecordId>,
}

impl Side {
    fn of(one: &TransactionRecord) -> Self {
        Self {
            entered: one.id,
            held: one.sources.iter().map(|record| record.id).collect(),
        }
    }

    /// Whether `one` is that purchase now: it holds all that this one held.
    fn is(&self, one: &TransactionRecord) -> bool {
        if self.held.is_empty() {
            return self.entered == one.id;
        }
        self.held.is_subset(&Self::of(one).held)
    }
}

#[derive(Default)]
pub(super) struct Noted {
    /// Of each card, the questions that nobody ended yet.
    open: [BTreeSet<Pair>; 2],
    /// The two sides of each answer that two are apart: a dismissal, or a line taken out.
    apart: Vec<[Side; 2]>,
    /// Which file brought each record, as the person shared them: the clock may say otherwise.
    came: BTreeMap<SourceRecordId, usize>,
    /// The records that the lines of each file stood for when it was shared.
    stood: Vec<BTreeSet<SourceRecordId>>,
}

impl Noted {
    /// Notes that `listed` was shared, and `all` is there since. The records that weren't there
    /// came last. Each line stands for a record that its purchase shows, or without one left for
    /// a record that its purchase showed before a merge.
    pub(super) fn shared(&mut self, all: &Purchases, listed: &Listed) {
        let last = self.came.values().max().map_or(0, |last| last + 1);
        for record in all.values().flat_map(|one| &one.sources) {
            self.came.entry(record.id).or_insert(last);
        }
        let mut held: BTreeMap<Says, Vec<_>> = BTreeMap::new();
        for one in all.values() {
            for record in &one.sources {
                let before = Some(self.came[&record.id]) != self.came(one);
                let number = numbered(record.provider_txn_id.as_str());
                let alike = held.entry(recorded(&record.fields)).or_default();
                alike.push((before, number, record.id));
            }
        }
        let mut stood = BTreeSet::new();
        for (look, mut alike) in held {
            let lines = listed.iter().filter(|(_, says)| *says == look).count();
            alike.sort_unstable();
            stood.extend(alike.iter().take(lines).map(|(.., id)| *id));
        }
        assert_eq!(stood.len(), listed.len(), "a line without a record");
        self.stood.push(stood);
    }

    /// When the last line of `one` came, if it has any.
    fn came(&self, one: &TransactionRecord) -> Option<usize> {
        let records = one.sources.iter();
        records.map(|record| self.came[&record.id]).max()
    }

    /// The two in the order in which their last lines came. One file brought no more than one.
    pub(super) fn in_order<'t>(
        &self,
        one: &'t TransactionRecord,
        other: &'t TransactionRecord,
    ) -> [&'t TransactionRecord; 2] {
        let (its, others) = (self.came(one), self.came(other));
        assert!(its != others, "one file brought both");
        if its < others {
            [one, other]
        } else {
            [other, one]
        }
    }

    /// Whether two lines of one file stood for records that the two hold now, or that they
    /// `show` now.
    pub(super) fn lists_both(
        &self,
        show: bool,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) -> bool {
        let of = |one: &TransactionRecord| -> BTreeSet<SourceRecordId> {
            let last = self.came(one);
            let its = one.sources.iter().map(|record| record.id);
            its.filter(|id| !show || Some(self.came[id]) == last)
                .collect()
        };
        let (one, other) = (of(one), of(other));
        let mut files = self.stood.iter();
        files.any(|file| !file.is_disjoint(&one) && !file.is_disjoint(&other))
    }

    /// The person told the two apart, as they are now. That ends the question about them.
    pub(super) fn told_apart(
        &mut self,
        card: usize,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) {
        self.open[card].remove(&pair(one.id, other.id));
        self.apart.push([Side::of(one), Side::of(other)]);
    }

    /// The person merged `gone` into `kept`, of those `before`. What was asked about `gone` is
    /// asked about `kept`, unless the person already told that one from `kept`.
    pub(super) fn merged(
        &mut self,
        card: usize,
        before: &Purchases,
        kept: TransactionId,
        gone: TransactionId,
    ) {
        let apart = |other: TransactionId| {
            let (kept, other) = (&before[&kept], &before[&other]);
            let mut answers = self.apart.iter();
            answers.any(|[a, b]| a.is(kept) && b.is(other) || a.is(other) && b.is(kept))
        };
        let open = self.open[card].iter().filter_map(|two| {
            let other = match *two {
                (one, other) if one == gone => other,
                (other, one) if one == gone => other,
                two => return Some(two),
            };
            (other != kept && !apart(other)).then(|| pair(kept, other))
        });
        self.open[card] = open.collect();
    }

    /// Checks that each question of `card` that `all` no longer asks was ended by somebody: the
    /// person, as noted, or one file that lists what each of the two shows.
    pub(super) fn watch(&mut self, card: usize, all: &Purchases) {
        let asked = questions(all);
        for (one, other) in self.open[card].difference(&asked) {
            let proven = self.lists_both(true, &all[one], &all[other]);
            assert!(proven, "a question that nobody ended is gone");
        }
        self.open[card] = asked;
    }
}
