//! The person's answers to the list of possible duplicates: which two are one, by what they know
//! they bought, merging these and telling the others apart.

use std::collections::BTreeSet;

use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_store::TransactionRecord;

use super::bank::{Chance, Purchases, Says, recorded, says, showing};
use super::questions::{pair, questions};
use super::{MERGED_THOUGH_LISTED, Refused, Story, asked_about, done_to, itself, number};

impl Story<'_> {
    /// Whether two of `all` are one purchase, as far as the person can tell: what the one said
    /// was corrected to what the other says, and there are more of the old than they bought.
    fn is_one(&self, card: usize, all: &Purchases, one: TransactionId, two: TransactionId) -> bool {
        let its = &self.cards[card];
        let (one, two) = (&all[&one], &all[&two]);
        if one.sources.is_empty() && two.sources.is_empty() {
            return self.entered[&one.id] == self.entered[&two.id];
        }
        for (entry, line) in [(one, two), (two, one)] {
            if entry.sources.is_empty() {
                let meant = &its.bank[self.entered[&entry.id]];
                return meant.versions.contains(&says(line));
            }
        }
        // One file listed both, whichever of several equal ones the bank meant.
        let side_by_side = its.files.iter().any(|listed| {
            [one, two].into_iter().all(|one| {
                let lines = listed.iter().filter(|(_, look)| *look == says(one));
                lines.count() >= number(all, one)
            })
        });
        // Or one brought both, though it was undone since: the person saw it.
        if side_by_side || self.noted.came_together(one, two) {
            return false;
        }
        let [old, new] = self.noted.in_order(one, two);
        // The bank says a thing once of a purchase. If the later one took in a line like the older
        // already, the older is another: merged after all, that line would only be left instead.
        let mut lines = new.sources.iter().map(|record| recorded(&record.fields));
        if lines.any(|line| line == says(old)) {
            return false;
        }
        let (old, new) = (says(old), says(new));
        its.corrected(&old, &new) && showing(all, &old) > its.told_of(&old)
    }

    /// The lines to take out of the two before they can be merged, each with the purchase that
    /// holds it. If a file lists the one as it is and the other as it was before, that line may be
    /// another purchase's: what coffer says of the file names it, and once it is taken out nothing
    /// keeps the two apart (§5.1). If a file lists both as they were before, it is enough that the
    /// lines of one are another's. `None` if the bank never said such a line of another: the file
    /// lists the two, so they are two.
    async fn lines_of_others(
        &self,
        card: usize,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) -> Option<BTreeSet<(TransactionId, SourceRecordId)>> {
        let its = &self.cards[card];
        let sides = [(one, other), (other, one)];
        let mut of_others = BTreeSet::new();
        let mut both_as_before = Vec::new();
        for listed in &its.files {
            let has = |look: &Says| listed.iter().any(|(_, line)| line == look);
            let told = self.preview(card, listed).await.listed_as_before;
            // The lines of before, and whether the bank said each of another.
            let before = |it: &TransactionRecord| -> Vec<(SourceRecordId, bool)> {
                let lines = it.sources.iter();
                let lines = lines.map(|record| (record.id, recorded(&record.fields)));
                let lines = lines.filter(|(_, look)| *look != says(it) && has(look));
                lines
                    .map(|(id, look)| (id, its.said_of_another(&look, &says(it))))
                    .collect()
            };
            let as_it_is = |it: &TransactionRecord| has(&says(it));
            for (it, beside) in sides {
                if !as_it_is(beside) || !told.contains(&it.id) {
                    continue;
                }
                for (record, of_another) in before(it) {
                    if !of_another {
                        return None;
                    }
                    of_others.insert((it.id, record));
                }
            }
            if sides
                .iter()
                .all(|(it, _)| !as_it_is(it) && told.contains(&it.id))
            {
                both_as_before.push(sides.map(|(it, _)| (it.id, before(it))));
            }
        }
        for sides in both_as_before {
            let out = |(it, lines): &(TransactionId, Vec<(SourceRecordId, bool)>)| {
                let mut lines = lines.iter();
                lines.all(|(record, _)| of_others.contains(&(*it, *record)))
            };
            if sides.iter().any(out) {
                continue;
            }
            let mut sides = sides.into_iter();
            let (it, lines) = sides.find(|(_, lines)| lines.iter().all(|(_, others)| *others))?;
            of_others.extend(lines.into_iter().map(|(record, _)| (it, record)));
        }
        Some(of_others)
    }

    /// Merges two that seem one. Only two that were both worked on can't be, or two that a file
    /// lists, until the lines that are another's are taken out. False, and nothing is done, if
    /// none is.
    async fn merge(
        &mut self,
        card: usize,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) -> bool {
        let both = one.notes.is_some() && other.notes.is_some();
        match self.try_merge(card, one, other).await {
            Ok(()) => return true,
            Err(Refused::Worked) => {
                assert!(both, "two that are one can't be merged");
                if one.sources.is_empty() && other.sources.is_empty() {
                    self.give_up(card, one, other).await;
                }
                return true;
            }
            Err(Refused::Apart) if both => return true,
            Err(Refused::Apart) => {}
        }
        let world = self.world;
        let Some(of_others) = self.lines_of_others(card, one, other).await else {
            return false;
        };
        let mut taken = Vec::new();
        for (it, record) in of_others {
            taken.push(self.take_out(card, it, record).await.id);
        }
        let (one, other) = (world.one(one.id).await, world.one(other.id).await);
        let merged = self.try_merge(card, &one, &other).await;
        assert_eq!(merged, Ok(()), "two that are one can't be merged");
        // The bank may have corrected the purchase of that line since: then it is that one.
        for line in taken {
            let (line, all) = (world.one(line).await, self.all(card).await);
            let its = &self.cards[card];
            if showing(&all, &says(&line)) <= its.told_of(&says(&line)) {
                continue;
            }
            // Not one that took in an equal line already, nor one that a file lists beside it.
            let now = all.values().find(|now| {
                let others = [one.id, other.id, line.id];
                let mut lines = now.sources.iter().map(|record| recorded(&record.fields));
                !others.contains(&now.id)
                    && its.corrected(&says(&line), &says(now))
                    && !lines.any(|look| look == says(&line))
                    && !self.listed_apart(now, &line)
            });
            let Some(now) = now else {
                // Then an equal one is that purchase, and coffer still asks about it. Or the person
                // merged or dismissed a wrong one of several equal ones before: what is left has
                // nothing to be asked about with only if a file or the person tells it from each
                // purchase that it may have become (`wrong_answers.rs`).
                let asked = asked_about(&all);
                let mut equal = all.values().filter(|one| says(one) == says(&line));
                let told = equal.any(|one| asked.contains_key(&one.id));
                let mut later = all
                    .values()
                    .filter(|now| its.corrected(&says(&line), &says(now)));
                let known = later
                    .all(|now| self.listed_apart(now, &line) || self.noted.are_apart(now, &line));
                assert!(told || known, "nothing asks about a line of before");
                self.happened.left_over += usize::from(!told);
                continue;
            };
            let merged = self.try_merge(card, now, &line).await;
            assert_eq!(
                merged,
                Ok(()),
                "a line of before can't be merged with its own"
            );
        }
        true
    }

    /// Both were entered by hand and hold no line: the person keeps `kept`, and agrees to lose what
    /// they typed of `gone`.
    async fn give_up(&mut self, card: usize, kept: &TransactionRecord, gone: &TransactionRecord) {
        let before = self.watch(card).await;
        let ledger = &self.world.server.ledger;
        let merged = ledger.merge(&self.world.alice, kept.id, gone.id, true);
        assert!(merged.await.unwrap().id == kept.id, "the other is kept");
        let now = self.world.one(kept.id).await;
        assert!(itself(&now) == itself(kept), "the one kept changed");
        self.notes.remove(&gone.id);
        self.entered.remove(&gone.id);
        self.typed.remove(&gone.id);
        self.noted.merged(card, &before, kept.id, gone.id);
        self.watch(card).await;
        self.happened.merged += 1;
    }

    /// Merges the two, whichever way loses nothing, and checks that it ends no other question:
    /// each is still asked, of the one kept if it was of the other.
    async fn try_merge(
        &mut self,
        card: usize,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) -> Result<(), Refused> {
        let before = self.watch(card).await;
        let listed = self.listed_apart(&before[&one.id], &before[&other.id]);
        let ledger = &self.world.server.ledger;
        for (kept, gone) in [(one, other), (other, one)] {
            let merged = ledger.merge(&self.world.alice, kept.id, gone.id, false);
            let merged = match merged.await {
                Ok(merged) => merged,
                Err(err) => match self.refused(&err, one, other) {
                    Refused::Apart => return Err(Refused::Apart),
                    Refused::Worked => continue,
                },
            };
            assert!(!listed, "{MERGED_THOUGH_LISTED}");
            let (stays, goes) = if merged.id == kept.id {
                (kept, gone)
            } else {
                (gone, kept)
            };
            let merged = self.world.one(merged.id).await;
            let [_, last] = self.noted.in_order(one, other);
            assert!(says(&merged) == says(last), "it shows another line");
            assert!(done_to(&merged) == done_to(stays), "a merge lost something");
            self.noted.merged(card, &before, stays.id, goes.id);
            self.watch(card).await;
            self.happened.merged += 1;
            return Ok(());
        }
        Err(Refused::Worked)
    }

    /// Goes through the list of possible duplicates, but for some: the lines that may be the
    /// fewest purchases first, each with the one that the fewest others may be.
    pub(super) async fn settle(&mut self, chance: &mut Chance, card: usize) {
        let mut asking: Vec<_> = self.with_entered(card).await.into_values().collect();
        asking.retain(|one| !one.duplicate_candidates.is_empty());
        asking.sort_by_key(|one| (one.duplicate_candidates.len(), one.id));
        for one in asking {
            if chance.one_in(3) {
                continue;
            }
            // An answer to another question may have taken it.
            let all = self.with_entered(card).await;
            let Some(one) = all.get(&one.id) else {
                continue;
            };
            let asked = asked_about(&all);
            let maybe = one.duplicate_candidates.iter().copied();
            let (mut same, mut two): (Vec<_>, Vec<_>) =
                maybe.partition(|other| self.is_one(card, &all, one.id, *other));
            same.sort_by_key(|other| (asked[other], *other));
            let mut answered = false;
            for other in same {
                answered = self.merge(card, &all[&other], one).await;
                if answered {
                    break;
                }
                two.push(other);
            }
            if !answered && !two.is_empty() {
                let ledger = &self.world.server.ledger;
                let told = ledger.dismiss_duplicate(&self.world.alice, one.id, &two);
                told.await.unwrap();
                for other in &two {
                    self.noted.told_apart(card, one, &all[other]);
                }
                let two: BTreeSet<_> = two.iter().map(|other| pair(one.id, *other)).collect();
                let left: BTreeSet<_> = questions(&all).difference(&two).copied().collect();
                let asks = questions(&self.with_entered(card).await);
                assert!(asks.is_superset(&left), "it answers another question");
                assert!(asks.is_disjoint(&two), "it is still asked");
                // Told that one entered by hand isn't this line, coffer asks about the next.
                let by_hand = |id| self.entered.contains_key(id);
                let mut more = asks.difference(&left);
                let next = more.all(|(one, other)| by_hand(one) || by_hand(other));
                assert!(next, "it asks about two that no person entered");
                self.watch(card).await;
                self.happened.dismissed += 1;
            }
        }
    }
}
