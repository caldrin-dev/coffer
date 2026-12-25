//! A purchase merged by mistake into one that coffer asks about, though it is like nothing that
//! one is asked about with, and taken out again: it answers no question.

use std::collections::BTreeSet;

use coffer_domain::ids::TransactionId;
use coffer_store::TransactionRecord;

use super::Story;
use super::bank::{Chance, Purchases, recorded, says};
use super::questions::{has_the_most, may_still_be_one, questions};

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

    /// Each question there was is still asked once the other is out again, but for one that the
    /// merge ended, if as many as the most are asked instead.
    pub(super) async fn pass_through(&mut self, chance: &mut Chance, card: usize) {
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
        // What the merge ended is asked again, but for two that can't be merged, since a file lists
        // the one beside a line of the other, or that an answer stands about (§5.4).
        let all = self.with_entered(card).await;
        let asked_again = gone.iter().all(|(a, b)| {
            let (a, b) = (&all[a], &all[b]);
            self.noted.lists_both(false, a, b) || self.noted.are_apart(a, b)
        });
        assert!(
            asked_again || has_the_most(&asks, one),
            "a question that the merge ended isn't asked again"
        );
        self.happened.parted += 1;
    }
}
