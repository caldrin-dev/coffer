//! What the test notes for itself: what each file listed, which questions are open and what the
//! person told apart. None of it is read from what coffer keeps of that.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{SourceRecordId, StatementImportId, TransactionId};
use coffer_store::TransactionRecord;

use super::bank::{Card, Listed, Purchases, Says, recorded};
use super::questions::{Pair, asked_again, pair, questions};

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

/// A file that the person shared.
pub(super) struct Shared {
    card: usize,
    pub(super) import: StatementImportId,
    pub(super) listed: Listed,
    /// The records it lists: of each print, as many of the lowest-numbered as it has lines.
    pub(super) lists: BTreeSet<SourceRecordId>,
    /// The records that its lines stand for: when it was shared, or another once one of these is
    /// gone.
    stood: BTreeSet<SourceRecordId>,
    pub(super) undone: bool,
}

#[derive(Default)]
pub(super) struct Noted {
    /// Of each card, the questions that nobody ended yet.
    open: [BTreeSet<Pair>; 2],
    /// The two sides of each answer that two are apart: a dismissal, or a line taken out.
    apart: Vec<[Side; 2]>,
    /// Which file brought each record, as the person shared them: the clock may say otherwise.
    came: BTreeMap<SourceRecordId, usize>,
    /// What each record says, and its number among those that say the same.
    prints: BTreeMap<SourceRecordId, (Says, usize)>,
    shared: Vec<Shared>,
    /// Of each card, the records that no file lists any more and that an undo left for the person.
    kept: [BTreeSet<SourceRecordId>; 2],
    /// The record that each purchase showed when coffer asked about it. A purchase merged and
    /// taken out again has another id, but the same record.
    asked: BTreeSet<SourceRecordId>,
    /// Of each undo, the records shown that its file listed and no file left did.
    alone: Vec<BTreeSet<SourceRecordId>>,
    /// How many lines came to stand for another record.
    pub(super) moved: usize,
    /// The purchases that the person took a line out of.
    pub(super) taken_from: BTreeSet<TransactionId>,
}

impl Noted {
    /// Notes that `listed` was shared, and `all` is there since. The records that weren't there
    /// came last. Each line stands for a record that its purchase shows, or without one left for
    /// a record that its purchase showed before a merge.
    pub(super) fn shared(
        &mut self,
        card: usize,
        import: StatementImportId,
        all: &Purchases,
        listed: &Listed,
    ) {
        let last = self.came.values().max().map_or(0, |last| last + 1);
        for record in all.values().flat_map(|one| &one.sources) {
            self.came.entry(record.id).or_insert(last);
            let number = numbered(record.provider_txn_id.as_str());
            let print = (recorded(&record.fields), number);
            self.prints.insert(record.id, print);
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
        let lists = self.lowest(all, listed);
        assert_eq!(lists.len(), listed.len(), "a file lists too few");
        self.kept[card].retain(|record| !lists.contains(record));
        self.shared.push(Shared {
            card,
            import,
            listed: listed.clone(),
            lists,
            stood,
            undone: false,
        });
    }

    /// Of each print of `listed`, as many of the lowest-numbered records there as it has lines.
    fn lowest(&self, all: &Purchases, listed: &Listed) -> BTreeSet<SourceRecordId> {
        let there = all.values().flat_map(|one| &one.sources);
        let mut there: Vec<_> = there.map(|one| (&self.prints[&one.id], one.id)).collect();
        there.sort_unstable();
        let mut left: BTreeMap<&Says, usize> = BTreeMap::new();
        for (_, look) in listed {
            *left.entry(look).or_default() += 1;
        }
        let mut lowest = BTreeSet::new();
        for ((look, _), record) in there {
            if let Some(lines) = left.get_mut(look).filter(|lines| **lines > 0) {
                *lines -= 1;
                lowest.insert(record);
            }
        }
        lowest
    }

    /// The files of `card` that weren't undone, or those that were and weren't shared again since.
    pub(super) fn files(&self, card: usize, undone: bool) -> Vec<&Shared> {
        let its = self.shared.iter().filter(|file| file.card == card);
        let (out, of_now): (Vec<_>, Vec<_>) = its.partition(|file| file.undone);
        if !undone {
            return of_now;
        }
        let lines = |file: &Shared| {
            let mut lines: Vec<_> = file.listed.iter().map(|(_, says)| says.clone()).collect();
            lines.sort_unstable();
            lines
        };
        let is_in = |file: &Shared| of_now.iter().any(|one| lines(one) == lines(file));
        out.into_iter().filter(|file| !is_in(file)).collect()
    }

    /// Whether coffer asked about `one` as it is, whatever it was merged with and parted from since.
    pub(super) fn was_asked(&self, one: &TransactionRecord) -> bool {
        let last = self.came(one);
        let mut records = one.sources.iter();
        records.any(|record| Some(self.came[&record.id]) == last && self.asked.contains(&record.id))
    }

    /// The records of `card` that a file lists which wasn't undone, but for those of `except`.
    pub(super) fn listed(
        &self,
        card: usize,
        except: Option<StatementImportId>,
    ) -> BTreeSet<SourceRecordId> {
        let files = self.files(card, false).into_iter();
        let others = files.filter(|file| Some(file.import) != except);
        others.flat_map(|file| &file.lists).copied().collect()
    }

    /// Checks that the records there are those that a file lists and those kept for the person,
    /// and that each file still lists the lowest-numbered.
    pub(super) fn check(&self, card: usize, all: &Purchases) {
        let there = all.values().flat_map(|one| &one.sources);
        let there: BTreeSet<_> = there.map(|record| record.id).collect();
        let kept = &self.kept[card];
        let owed: BTreeSet<_> = self.listed(card, None).union(kept).copied().collect();
        assert!(there.is_superset(&owed), "a record is lost");
        assert!(there == owed, "a record that no file lists is left");
        for file in self.files(card, false) {
            let lowest = self.lowest(all, &file.listed);
            assert!(file.lists == lowest, "a file lists others than the lowest");
        }
    }

    /// How many records that say `look` are kept for the person, though no file lists them.
    pub(super) fn kept_saying(&self, card: usize, look: &Says) -> usize {
        let kept = self.kept[card].iter();
        kept.filter(|record| self.prints[*record].0 == *look)
            .count()
    }

    /// What all records kept for the person say.
    pub(super) fn kept_looks(&self, card: usize) -> impl Iterator<Item = &Says> {
        self.kept[card].iter().map(|record| &self.prints[record].0)
    }

    /// Whether nothing but an undo that kept `one` for the person says what it shows.
    pub(super) fn shows_kept(&self, card: usize, one: &TransactionRecord) -> bool {
        let last = self.came(one);
        let mut records = one.sources.iter();
        records.any(|record| {
            Some(self.came[&record.id]) == last && self.kept[card].contains(&record.id)
        })
    }

    /// How many of `all` are kept for the person at what no file says any more, and showed `look`
    /// before a merge: the files say it, but the person was told that the purchase stays whole.
    /// No more than there are purchases that the bank corrected so since those files: any other
    /// such line is another purchase's, and the person takes it out (§5.2).
    pub(super) fn hidden(&self, card: usize, its: &Card, all: &Purchases, look: &Says) -> usize {
        let hides = |one: &&TransactionRecord| {
            let mut records = one.sources.iter();
            super::bank::says(one) != *look
                && self.shows_kept(card, one)
                && records.any(|record| self.prints[&record.id].0 == *look)
        };
        let mut hiding: BTreeMap<Says, usize> = BTreeMap::new();
        for one in all.values().filter(hides) {
            *hiding.entry(super::bank::says(one)).or_default() += 1;
        }
        let hiding = hiding.into_iter();
        let hidden = hiding.map(|(now, many)| many.min(its.corrected_since(look, &now)));
        hidden.sum()
    }

    /// `import` was undone, which left the records `kept` for the person and took `gone`: `all`
    /// is there since. The purchases that a line of another file is about from then on, though
    /// they don't show it.
    pub(super) fn undone(
        &mut self,
        card: usize,
        import: StatementImportId,
        kept: BTreeSet<SourceRecordId>,
        gone: &BTreeSet<SourceRecordId>,
        all: &Purchases,
    ) -> BTreeSet<TransactionId> {
        let mut files = self.shared.iter_mut();
        files.find(|file| file.import == import).unwrap().undone = true;
        self.kept[card].extend(kept);
        self.stand_without(card, gone, all)
    }

    /// The records `gone` are no more. Each line of a file that stood for one stands for another
    /// that its file lists and none of its lines stands for: one that its purchase shows, or
    /// without one left the lowest-numbered. The purchases that don't show theirs.
    pub(super) fn stand_without(
        &mut self,
        card: usize,
        gone: &BTreeSet<SourceRecordId>,
        all: &Purchases,
    ) -> BTreeSet<TransactionId> {
        self.kept[card].retain(|record| !gone.contains(record));
        let mut spare = BTreeMap::new();
        for one in all.values() {
            for record in &one.sources {
                let before = Some(self.came[&record.id]) != self.came(one);
                let (look, number) = &self.prints[&record.id];
                spare.insert((look, before, number), (record.id, one.id));
            }
        }
        let mut as_before = BTreeSet::new();
        let files = self.shared.iter_mut();
        for file in files.filter(|file| file.card == card && !file.undone) {
            assert!(file.lists.is_disjoint(gone), "what a file lists is gone");
            let lost: Vec<_> = file.stood.intersection(gone).copied().collect();
            for record in lost {
                file.stood.remove(&record);
                let mut others = spare.iter().filter(|((look, ..), (other, _))| {
                    **look == self.prints[&record].0
                        && file.lists.contains(other)
                        && !file.stood.contains(other)
                });
                let ((_, before, _), (other, holder)) = others.next().unwrap();
                file.stood.insert(*other);
                self.moved += 1;
                if *before {
                    as_before.insert(*holder);
                }
            }
        }
        as_before
    }

    /// `import` was undone and `all` is there since: notes each two of these that it listed both
    /// and that no file left lists either of. Files shared later may list one each, and nothing
    /// asks whether these two are one (the ruled gap of §6).
    pub(super) fn left_alone(&mut self, card: usize, import: StatementImportId, all: &Purchases) {
        let mut files = self.shared.iter();
        let undone = files.find(|file| file.import == import).unwrap();
        let left = self.files(card, false);
        let shown = all.values().filter_map(|one| self.shows(one));
        let alone = shown.filter(|shows| {
            undone.stood.contains(shows) && !left.iter().any(|file| file.stood.contains(shows))
        });
        let alone: BTreeSet<_> = alone.collect();
        self.alone.push(alone);
    }

    /// Whether an undo left the two so, each as it is now.
    pub(super) fn were_left_alone(
        &self,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) -> bool {
        let (Some(one), Some(other)) = (self.shows(one), self.shows(other)) else {
            return false;
        };
        let mut alone = self.alone.iter();
        alone.any(|some| some.contains(&one) && some.contains(&other))
    }

    /// Checks that no open question of `card` is about two that one file lists, each as it is.
    pub(super) fn none_proven(&self, card: usize, all: &Purchases) {
        let proven = |(one, other): &Pair| self.lists_both(true, &all[one], &all[other]);
        assert!(
            !self.open[card].iter().any(proven),
            "a question is open that a file answers"
        );
    }

    /// The purchases `gone` are no more, and with them each question about one.
    pub(super) fn without(&mut self, card: usize, gone: &BTreeSet<TransactionId>) {
        self.open[card].retain(|(one, other)| !gone.contains(one) && !gone.contains(other));
    }

    /// The purchase `entered` is the person's own again, without `record`. What they told it from
    /// is still another.
    pub(super) fn returned(&mut self, entered: TransactionId, record: SourceRecordId) {
        for side in self.apart.iter_mut().flatten() {
            if side.held.remove(&record) && side.held.is_empty() {
                side.entered = entered;
            }
        }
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

    /// Whether one file brought what the two show, undone since or not. A file lists each purchase
    /// once, so the person who saw it knows that they are two.
    pub(super) fn came_together(&self, one: &TransactionRecord, other: &TransactionRecord) -> bool {
        self.came(one) == self.came(other)
    }

    /// The record that `one` shows, if it has any.
    fn shows(&self, one: &TransactionRecord) -> Option<SourceRecordId> {
        let last = self.came(one);
        let mut records = one.sources.iter().map(|record| record.id);
        records.find(|id| Some(self.came[id]) == last)
    }

    /// The pairs that undoing `import` owes a question about, once `all` is what it left: it
    /// listed both, no file left does but one lists one of them, they resemble each other, and
    /// nobody told them apart. Not those `open` already.
    pub(super) fn owed_again(
        &self,
        card: usize,
        import: StatementImportId,
        all: &Purchases,
        open: &BTreeSet<Pair>,
    ) -> BTreeSet<Pair> {
        let mut files = self.shared.iter();
        let undone = files.find(|file| file.import == import).unwrap();
        let mut listed = Vec::new();
        for one in all.values() {
            let Some(shows) = self.shows(one).filter(|shows| undone.stood.contains(shows)) else {
                continue;
            };
            let left = self.files(card, false).into_iter();
            let left = left.filter(|file| file.stood.contains(&shows));
            let left: Vec<&Listed> = left.map(|file| &file.listed).collect();
            listed.push((one, super::bank::says(one), left));
        }
        let mut owed = BTreeSet::new();
        for (at, (one, look, its)) in listed.iter().enumerate() {
            for (other, other_look, others) in &listed[..at] {
                let two = pair(one.id, other.id);
                if !open.contains(&two)
                    && !self.lists_both(true, one, other)
                    && !self.are_apart(one, other)
                    && asked_again(look, its, other_look, others)
                {
                    owed.insert(two);
                }
            }
        }
        owed
    }

    /// Whether the person told the two apart, as they are now.
    pub(super) fn are_apart(&self, one: &TransactionRecord, other: &TransactionRecord) -> bool {
        let mut answers = self.apart.iter();
        answers.any(|[a, b]| a.is(one) && b.is(other) || a.is(other) && b.is(one))
    }

    /// Whether the person told every line of the one from every line of the other. And whether any
    /// two that they didn't tell apart may be one purchase.
    fn told_exactly(&self, one: &TransactionRecord, other: &TransactionRecord) -> (bool, bool) {
        if one.sources.is_empty() || other.sources.is_empty() {
            return (self.are_apart(one, other), false);
        }
        let (mut told, mut alike) = (true, false);
        for its in &one.sources {
            for others in &other.sources {
                let about = |a: &Side, b: &Side| {
                    let held = a.held.contains(&its.id) && b.held.contains(&others.id);
                    held && a.is(one) && b.is(other)
                };
                let mut answers = self.apart.iter();
                if !answers.any(|[a, b]| about(a, b) || about(b, a)) {
                    told = false;
                    let (look, other_look) = (recorded(&its.fields), recorded(&others.fields));
                    alike |= super::questions::may_still_be_one(&look, &[], &other_look, &[]);
                }
            }
        }
        (told, alike)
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
        let mut files = self.shared.iter().filter(|file| !file.undone);
        files.any(|file| !file.stood.is_disjoint(&one) && !file.stood.is_disjoint(&other))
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

    /// The person took a line out of `left`, which is `parted` in `all` now. Checks that each
    /// question about `left` is still asked, or went along with the line, or is answered. And that
    /// each of the two is asked about with all it resembles, but for what a file or the person
    /// tells it from, or with the most.
    pub(super) fn parted(
        &mut self,
        card: usize,
        all: &Purchases,
        (left, parted): (TransactionId, TransactionId),
    ) {
        self.taken_from.insert(left);
        let asks = super::questions::questions(all);
        let gone: Vec<Pair> = self.open[card].difference(&asks).copied().collect();
        for two in gone {
            assert!(
                two.0 == left || two.1 == left,
                "an un-merge ends another question"
            );
            let other = if two.0 == left { two.1 } else { two.0 };
            let (one, two_are) = (&all[&left], &all[&other]);
            let went_along = asks.contains(&pair(parted, other));
            let (told, alike) = self.told_exactly(one, two_are);
            let ended = told || self.lists_both(true, one, two_are) || (went_along && !alike);
            assert!(ended, "an un-merge ends a question");
            let line = &all[&parted];
            let known = self.told_exactly(line, two_are).0 || self.lists_both(true, line, two_are);
            assert!(
                !told || went_along || known,
                "an un-merge loses the question about the line"
            );
            self.open[card].remove(&two);
        }
        let files = self.files(card, false);
        let listing = |record: SourceRecordId| -> Vec<&Listed> {
            let its = files.iter().filter(|file| file.stood.contains(&record));
            its.map(|file| &file.listed).collect()
        };
        for side in [&all[&left], &all[&parted]] {
            let Some(shows) = self.shows(side) else {
                continue;
            };
            let (look, its) = (super::bank::says(side), listing(shows));
            for other in all.values().filter(|other| other.id != side.id) {
                let Some(theirs) = self.shows(other) else {
                    continue;
                };
                if asks.contains(&pair(side.id, other.id)) {
                    let proven = self.lists_both(true, side, other);
                    assert!(!proven, "an un-merge leaves a question that a file answers");
                    continue;
                }
                let others = listing(theirs);
                let other_look = super::bank::says(other);
                let owed = !self.lists_both(false, side, other)
                    && !self.are_apart(side, other)
                    && super::questions::may_still_be_one(&look, &its, &other_look, &others);
                assert!(
                    !owed || super::questions::has_the_most(&asks, side.id),
                    "an un-merge leaves two that nothing asks about"
                );
            }
        }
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
        let apart = |other: TransactionId| self.are_apart(&before[&kept], &before[&other]);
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
    /// person, as noted, or one file that lists what each of the two shows. Two that are both the
    /// person's own again are as much of a question as before.
    pub(super) fn watch(&mut self, card: usize, all: &Purchases) {
        let asked = questions(all);
        for two in self.open[card].difference(&asked) {
            let proven = self.lists_both(true, &all[&two.0], &all[&two.1]);
            assert!(proven, "a question that nobody ended is gone");
        }
        for one in asked
            .iter()
            .flat_map(|(one, other)| [&all[one], &all[other]])
        {
            let last = self.came(one);
            let mut records = one.sources.iter().map(|record| record.id);
            self.asked
                .extend(records.find(|id| Some(self.came[id]) == last));
        }
        self.open[card] = asked;
    }
}
