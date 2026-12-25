//! A purchase merged by mistake into one that coffer asks about, though it is like nothing that
//! one is asked about with, and taken out again: it answers no question.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::TransactionId;
use coffer_store::TransactionRecord;

use super::Story;
use super::bank::{Chance, Purchases, recorded, says};
use super::questions::{Pair, may_still_be_one, pair, questions};

impl Story<'_> {
    /// Whether what `one` says is like nothing that `other` ever said.
    fn is_unlike(&self, one: &TransactionRecord, other: &TransactionRecord) -> bool {
        let look = says(one);
        let records = other.sources.iter().map(|its| recorded(&its.fields));
        let mut said = records.chain([says(other)]);
        let typed = self.typed.get(&other.id);
        !said.any(|its| may_still_be_one(&look, &[], &its, &[]))
            && typed.is_none_or(|(_, minor)| *minor != look.2)
    }

    /// The pairs of one that coffer asks about and one that can pass through it: those that hold
    /// several lines if there are any, since an answer may be about one line of them only.
    fn passing(&self, all: &Purchases) -> Vec<(TransactionId, TransactionId)> {
        let asks = questions(all);
        let mut pairs = Vec::new();
        for one in all.values().filter(|one| !one.sources.is_empty()) {
            let its = asks.iter().filter_map(|(a, b)| match one.id {
                id if id == *a => Some(&all[b]),
                id if id == *b => Some(&all[a]),
                _ => None,
            });
            let others: Vec<_> = its.collect();
            if others.is_empty() {
                continue;
            }
            for passes in all.values() {
                let single = passes.sources.len() == 1 && !passes.entered_by_hand;
                if passes.id != one.id
                    && single
                    && passes.notes.is_none()
                    && !asks.iter().any(|(a, b)| [a, b].contains(&&passes.id))
                    && !self.listed_apart(one, passes)
                    && others.iter().all(|other| self.is_unlike(passes, other))
                {
                    pairs.push((one.id, passes.id));
                }
            }
        }
        let several = |(one, _): &(TransactionId, TransactionId)| all[one].sources.len() > 1;
        if pairs.iter().any(several) {
            pairs.retain(several);
        }
        pairs
    }

    /// Each question there was is asked once the other is out again, whether or not the merge ended
    /// it meanwhile.
    pub(super) async fn pass_through(&mut self, chance: &mut Chance, card: usize) {
        if chance.one_in(3) {
            return self.stack(chance, card).await;
        }
        self.pass_one_through(chance, card).await;
    }

    /// Merges up to three into one that coffer asks about, on top of each other and whether or not
    /// it asks about them, and takes them out in another order. Each purchase then holds what it
    /// held before, so each question there was is asked, but for those that the person answered by
    /// taking one of these from another.
    async fn stack(&mut self, chance: &mut Chance, card: usize) {
        let asks = questions(&self.watch(card).await);
        let all = self.all(card).await;
        let about: BTreeSet<_> = asks
            .iter()
            .flat_map(|(one, other)| [*one, *other])
            .collect();
        let about: Vec<_> = about
            .into_iter()
            .filter(|one| all.contains_key(one))
            .collect();
        if about.is_empty() {
            return;
        }
        let one = chance.of(&about);
        let mut lines = Vec::new();
        for _ in 0..6 {
            let all = self.with_entered(card).await;
            let single = |it: &&TransactionRecord| {
                it.id != one && it.sources.len() == 1 && !it.entered_by_hand && it.notes.is_none()
            };
            let others: Vec<_> = all.values().filter(single).map(|it| it.id).collect();
            if others.is_empty() || lines.len() == 3 {
                break;
            }
            let other = chance.of(&others);
            let ledger = &self.world.server.ledger;
            match ledger.merge(&self.world.alice, one, other, false).await {
                Ok(merged) => assert!(merged.id == one, "the other is kept"),
                Err(err) => {
                    self.refused(&err, &all[&one], &all[&other]);
                    continue;
                }
            }
            self.noted.merged(card, &all, one, other);
            self.watch(card).await;
            lines.push((other, all[&other].sources[0].id));
        }
        // What each is now.
        let mut out = BTreeMap::from([(one, one)]);
        while !lines.is_empty() {
            let (other, record) = lines.swap_remove(chance.below(lines.len()));
            out.insert(other, self.take_out(card, one, record).await.id);
        }
        let now = questions(&self.with_entered(card).await);
        let is = |it: &TransactionId| out.get(it).copied().unwrap_or(*it);
        let told = |two: &Pair| out.contains_key(&two.0) && out.contains_key(&two.1);
        let mut unanswered = asks.iter().filter(|two| !told(two));
        let all_asked = unanswered.all(|(a, b)| now.contains(&pair(is(a), is(b))));
        assert!(all_asked, "a question is gone once a stack is taken apart");
        self.happened.parted += out.len() - 1;
    }

    async fn pass_one_through(&mut self, chance: &mut Chance, card: usize) {
        let before = self.watch(card).await;
        let pairs = self.passing(&before);
        if pairs.is_empty() {
            return;
        }
        let (one, passes) = chance.of(&pairs);
        let ledger = &self.world.server.ledger;
        let merged = ledger.merge(&self.world.alice, one, passes, false).await;
        let merged = match merged {
            Ok(merged) => merged.id,
            Err(err) => {
                self.refused(&err, &before[&one], &before[&passes]);
                return;
            }
        };
        assert!(merged == one, "the other is kept");
        self.noted.merged(card, &before, one, passes);
        let open = questions(&self.watch(card).await);
        let record = before[&passes].sources[0].id;
        self.take_out(card, one, record).await;

        let asks = questions(&self.with_entered(card).await);
        let gone: BTreeSet<_> = questions(&before).difference(&asks).copied().collect();
        let ended_by_it = gone.iter().any(|two| open.contains(two));
        assert!(!ended_by_it, "what passes through ends a question");
        // Each purchase holds what it held before, and nobody answered anything meanwhile.
        assert!(
            gone.is_empty(),
            "a question that the merge ended isn't asked again"
        );
        self.happened.parted += 1;
    }
}
