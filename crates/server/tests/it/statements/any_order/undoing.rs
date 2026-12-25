//! The person takes files back, shares them again, and deletes by hand what an undo left them.
//! What must be left is worked out from what the test noted, before coffer is asked.

use std::collections::BTreeSet;

use coffer_domain::ids::{SourceRecordId, StatementImportId, TransactionId};
use coffer_server::http::problem::ProblemCode;
use coffer_server::ledger::LedgerError;
use coffer_server::sync::statements::{ImportError, UndoPreview};
use coffer_store::TransactionRecord;

use super::bank::{Chance, Listed, Purchases, Says, showing};
use super::questions::{Pair, assert_asked_again, questions};
use super::{Story, done_to, itself};

const LISTED: &str = "a statement that was imported lists this transaction: it can be deleted once \
                      every import that lists it is undone";

/// What an undo does to the purchases of its file.
#[derive(Default)]
struct Owed {
    removed: BTreeSet<TransactionId>,
    kept: BTreeSet<TransactionId>,
    returned: BTreeSet<TransactionId>,
    in_another_file: BTreeSet<TransactionId>,
    /// The records that stay, though no file lists them any more.
    left: BTreeSet<SourceRecordId>,
    gone: BTreeSet<SourceRecordId>,
}

fn records(one: &TransactionRecord) -> impl Iterator<Item = SourceRecordId> {
    one.sources.iter().map(|record| record.id)
}

/// Checks that each of `before` is as it was, but for those of `except`, and that `after` has no
/// others.
fn assert_same(before: &Purchases, after: &Purchases, except: &BTreeSet<TransactionId>) {
    let others = before.iter().filter(|(id, _)| !except.contains(id));
    for (id, old) in others {
        let same = after.get(id).is_some_and(|one| itself(one) == itself(old));
        assert!(same, "a purchase is lost or changed");
    }
    let news = after.keys().any(|id| !before.contains_key(id));
    assert!(!news, "a purchase came from nowhere");
}

impl Story<'_> {
    /// What undoing `import` owes the person, by what the test noted.
    fn owed_by_undoing(&self, card: usize, import: StatementImportId, all: &Purchases) -> Owed {
        let files = self.noted.files(card, false);
        let its = files.iter().find(|file| file.import == import).unwrap();
        let elsewhere = self.noted.listed(card, Some(import));
        let mut owed = Owed::default();
        for one in all.values() {
            let listed: Vec<_> = records(one).filter(|id| its.lists.contains(id)).collect();
            let only = listed.iter().filter(|id| !elsewhere.contains(id)).copied();
            let only: Vec<_> = only.collect();
            if only.is_empty() {
                if !listed.is_empty() {
                    owed.in_another_file.insert(one.id);
                }
                continue;
            }
            let merged = one.sources.len() > 1;
            let entered = self.entered.contains_key(&one.id);
            if merged || (self.notes.contains_key(&one.id) && !entered) {
                owed.kept.insert(one.id);
                owed.left.extend(only);
                continue;
            }
            owed.gone.extend(only);
            if entered {
                owed.returned.insert(one.id);
            } else {
                owed.removed.insert(one.id);
            }
        }
        owed
    }

    /// Undoes a file, now and then after something else happened since its preview.
    pub(super) async fn take_back(&mut self, chance: &mut Chance, card: usize, may_wait: bool) {
        let files = self.noted.files(card, false).into_iter();
        let files = files.filter(|file| self.cards[card].can_go(&file.listed));
        let files: Vec<_> = files
            .map(|file| (file.import, file.listed.clone()))
            .collect();
        if files.is_empty() {
            return;
        }
        let (import, listed) = chance.of(&files);
        let world = self.world;
        let preview = world.imports.undo_preview(&world.alice, import).await;
        let preview = preview.unwrap();
        let late = may_wait && chance.one_in(4);
        if late {
            match chance.below(4) {
                0 => self.work_on(chance, card).await,
                1 => self.settle(chance, card).await,
                2 => self.mistake(chance, card).await,
                _ => {
                    let other = self.cards[card].export(chance);
                    let shown = self.preview(card, &other).await;
                    let held = self.import(card, &other, &shown).await;
                    assert!(held, "nothing happened since the preview");
                }
            }
            if !self.cards[card].can_go(&listed) {
                return;
            }
        }
        let held = self.undo(card, import, &listed, &preview).await;
        assert!(late || held, "nothing happened since the preview");
        self.happened.undo_stale += usize::from(!held);
    }

    /// Undoes what `preview` showed. False, and nothing changed, if the plan no longer held.
    async fn undo(
        &mut self,
        card: usize,
        import: StatementImportId,
        listed: &Listed,
        preview: &UndoPreview,
    ) -> bool {
        let world = self.world;
        let before = self.watch(card).await;
        let others = self.with_entered(1 - card).await;
        let owed = self.owed_by_undoing(card, import, &before);
        let plan = &preview.plan;
        let receipt = match world.imports.undo(&world.alice, import, plan).await {
            Err(ImportError::PlanChanged) => {
                assert!(self.with_entered(card).await == before, "it did something");
                return false;
            }
            done => done.unwrap(),
        };
        let after = self.with_entered(card).await;
        assert!(
            self.with_entered(1 - card).await == others,
            "another card changed"
        );

        let ids = |some: &[TransactionId]| some.iter().copied().collect::<BTreeSet<_>>();
        let many = |some: &BTreeSet<TransactionId>| u32::try_from(some.len()).unwrap();
        assert_eq!(preview.removed, many(&owed.removed), "how many go");
        assert_eq!(
            preview.in_another_file,
            many(&owed.in_another_file),
            "elsewhere"
        );
        assert!(ids(&preview.kept) == owed.kept, "others are kept");
        assert!(
            ids(&preview.returned) == owed.returned,
            "others are returned"
        );
        assert!(ids(&receipt.kept) == owed.kept, "the receipt says others");
        assert!(receipt.undone_at.is_some(), "it isn't undone");

        let touched = owed.removed.union(&owed.returned).copied().collect();
        assert_same(&before, &after, &touched);
        let left = owed.removed.iter().any(|id| after.contains_key(id));
        assert!(!left, "what only that file brought is left");
        for id in &owed.returned {
            let (one, typed) = (&after[id], self.typed[id]);
            assert!(
                one.sources.is_empty() && one.buyer.is_none(),
                "it holds a line"
            );
            assert!((one.posted_on, one.amount_minor) == typed, "not as entered");
            assert!(done_to(one) == done_to(&before[id]), "it lost its notes");
            for record in records(&before[id]) {
                self.noted.returned(*id, record);
            }
        }

        let again = world.imports.undo(&world.alice, import, plan).await;
        assert!(
            again.unwrap() == receipt,
            "a second undo says something else"
        );
        let same = self.with_entered(card).await == after;
        assert!(same, "a second undo does something");

        let lines: Purchases = self.all(card).await;
        let as_before = self
            .noted
            .undone(card, import, owed.left, &owed.gone, &lines);
        assert!(
            ids(&preview.left_as_before) == as_before,
            "others are as before"
        );
        self.noted.left_alone(card, import, &lines);
        self.cards[card].take_back(listed);
        self.happened.removed += owed.removed.len();
        self.happened.kept += owed.kept.len();
        self.happened.returned += owed.returned.len();
        self.happened.in_another_file += owed.in_another_file.len();
        self.happened.as_before += as_before.len();
        let open = questions(&before);
        let again = self.noted.owed_again(card, import, &after, &open);
        let asked = self.gone(card, &before, &owed.removed, &again).await;
        assert_eq!(
            usize::try_from(preview.asked_again).unwrap(),
            asked,
            "how many are asked about"
        );
        self.happened.asked_again += asked;
        true
    }

    /// The purchases `gone`, of those `before`, are no more. No question about two others ended,
    /// and besides the pairs `again` only what a person entered and no line shows is asked about
    /// anew. How many of `again` are.
    async fn gone(
        &mut self,
        card: usize,
        before: &Purchases,
        gone: &BTreeSet<TransactionId>,
        again: &BTreeSet<Pair>,
    ) -> usize {
        self.noted.without(card, gone);
        let all = self.watch(card).await;
        self.noted.none_proven(card, &all);
        let asks = questions(&all);
        let by_hand = |id: &TransactionId| all[id].sources.is_empty();
        let asked = questions(before);
        let news = asks.difference(&asked).copied();
        let news = news.filter(|(one, other)| !by_hand(one) && !by_hand(other));
        let news: BTreeSet<Pair> = news.collect();
        assert_asked_again(&news, again);
        let asks = asks.into_iter();
        self.asked
            .extend(asks.flat_map(|(one, other)| [one, other]));
        self.look_again(card).await;
        self.check(card).await;
        news.len()
    }

    /// Looks at each file that is still in: all of it is there, or coffer says what isn't, and
    /// the person takes out the lines that they miss.
    async fn look_again(&mut self, card: usize) {
        let files = self.noted.files(card, false).into_iter();
        let files: Vec<Listed> = files.map(|file| file.listed.clone()).collect();
        for listed in files {
            let preview = self.preview(card, &listed).await;
            assert_eq!(preview.to_add, 0, "a line of another file is gone");
            let told = [&*preview.merged_but_two, &*preview.listed_as_before].concat();
            let all = self.all(card).await;
            let looks: BTreeSet<&Says> = listed.iter().map(|(_, says)| says).collect();
            let short = looks.iter().any(|look| {
                let lines = listed.iter().filter(|(_, says)| says == *look).count();
                showing(&all, look) < lines
            });
            assert!(!short || !told.is_empty(), "nothing says that a line hides");
            self.part(card, &told).await;
        }
    }

    /// Shares again a file that was undone.
    pub(super) async fn share_again(&mut self, chance: &mut Chance, card: usize) {
        let files = self.noted.files(card, true).into_iter();
        let files = files.filter(|file| self.cards[card].can_come(&file.listed));
        let files: Vec<Listed> = files.map(|file| file.listed.clone()).collect();
        if files.is_empty() {
            return;
        }
        let listed = chance.of(&files);
        let preview = self.preview(card, &listed).await;
        let held = self.import(card, &listed, &preview).await;
        assert!(held, "nothing happened since the preview");
        self.happened.again += 1;
    }

    /// Deletes by hand a purchase that an undo left. Without any, tries one that a file lists.
    pub(super) async fn delete(&mut self, chance: &mut Chance, card: usize) {
        let before = self.watch(card).await;
        let lines: Vec<_> = self.all(card).await.into_values().collect();
        if lines.is_empty() {
            return;
        }
        let listed = self.noted.listed(card, None);
        let left = lines.iter();
        let left = left.filter(|one| records(one).all(|id| !listed.contains(&id)));
        let left: Vec<_> = left.cloned().collect();
        let world = self.world;
        let ledger = &world.server.ledger;
        if left.is_empty() {
            let one = chance.of(&lines).id;
            let refused = ledger.delete_transaction(&world.alice, one).await;
            let Err(LedgerError::Conflict(ProblemCode::Conflict, why)) = refused else {
                panic!("a purchase that a file lists is deleted");
            };
            assert_eq!(why, LISTED);
            assert!(self.with_entered(card).await == before, "it did something");
            self.happened.not_deleted += 1;
            return;
        }
        let one = chance.of(&left);
        let deleted = ledger.delete_transaction(&world.alice, one.id).await;
        deleted.unwrap();
        self.notes.remove(&one.id);
        self.entered.remove(&one.id);
        let gone = BTreeSet::from([one.id]);
        assert_same(&before, &self.with_entered(card).await, &gone);
        let (lines, held) = (self.all(card).await, records(&one).collect());
        assert!(!lines.contains_key(&one.id), "it is still there");
        let as_before = self.noted.stand_without(card, &held, &lines);
        self.happened.as_before += as_before.len();
        self.happened.deleted += 1;
        self.gone(card, &before, &gone, &BTreeSet::new()).await;
    }
}
