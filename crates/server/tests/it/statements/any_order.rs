//! Two cards lived at random: a bank makes purchases, equal ones too, and corrects them, and a
//! person shares files of some days, enters purchases by hand, writes notes, settles possible
//! duplicates, and merges and parts others. The person knows what the bank meant, and coffer
//! doesn't. Whatever the order, no note, review or buyer ends on another purchase than its own,
//! and a card costs what its lines say, but for what is on the list of possible duplicates.
//!
//! `STATEMENT_SEEDS=<first>..<last>` runs others than the usual ones.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{AccountId, ProviderAccountId, StatementOperationId, TransactionId};
use coffer_domain::transactions::ReviewStatus;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{
    ChangedLines, ImportError, ImportRequest, Preview, Shown, Target,
};
use coffer_store::{ImportedFields, TransactionRecord};
use jiff::civil::{Date, date};
use jiff::{SignedDuration, Span};

use super::guards::{BANK_FEEDS, account, bank_account, conflict};
use super::{LAYOUT, STORE, World, counts, file, new_card, world};

const STEPS: usize = 18;

/// Repeatable chance (`SplitMix64`).
struct Chance(u64);

impl Chance {
    /// A number below `many`.
    fn below(&mut self, many: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        usize::try_from((mixed ^ (mixed >> 31)) % u64::try_from(many).unwrap()).unwrap()
    }

    fn one_in(&mut self, many: usize) -> bool {
        self.below(many) == 0
    }

    fn of<T: Clone>(&mut self, some: &[T]) -> T {
        some[self.below(some.len())].clone()
    }

    fn amount(&mut self) -> i64 {
        -1200 - 60 * i64::try_from(self.below(9)).unwrap()
    }
}

/// What a line or a purchase says: the day made, the day cleared, the amount, the wording, the
/// buyer.
type Says = (Date, Date, i64, String, String);

const WORDINGS: [&str; 3] = ["CAFE", "STORE", "BAKERY"];
const BUYERS: [&str; 3] = ["Ada", "Bea", ""];

fn says(one: &TransactionRecord) -> Says {
    let buyer = one.buyer.as_ref().map(|one| one.as_str().to_owned());
    (
        one.transacted_on.unwrap_or(one.posted_on),
        one.posted_on,
        one.amount_minor,
        one.raw_description.as_str().to_owned(),
        buyer.unwrap_or_default(),
    )
}

fn recorded(one: &ImportedFields) -> Says {
    let buyer = one.buyer.as_ref().map(|one| one.as_str().to_owned());
    (
        one.transacted_on.unwrap(),
        one.posted_on,
        one.amount_minor,
        one.description.as_str().to_owned(),
        buyer.unwrap_or_default(),
    )
}

fn shown(one: &Shown) -> Says {
    (
        one.made_on.unwrap(),
        one.cleared_on,
        one.amount_minor,
        one.description.clone(),
        one.buyer.clone().unwrap_or_default(),
    )
}

fn row((made, cleared, minor, wording, buyer): &Says) -> String {
    let (whole, part) = (-minor / 100, -minor % 100);
    format!("{made},{cleared},{wording},,Bought,{whole}.{part:02},{buyer}")
}

/// A purchase as the bank knows it: all that it ever said of it, the last said last.
struct Meant {
    versions: Vec<Says>,
    /// The version that a file brought last.
    landed: Option<usize>,
}

impl Meant {
    fn now(&self) -> &Says {
        self.versions.last().unwrap()
    }

    fn was(&self, one: &Says) -> bool {
        self.versions.contains(one)
    }
}

struct Card {
    account: AccountId,
    bank: Vec<Meant>,
    files: Vec<Vec<String>>,
    /// Of each line, the most that one file listed.
    most: BTreeMap<String, usize>,
}

impl Card {
    /// The bank never says of a purchase what it said of another before it corrected that one.
    fn is_new(&self, one: &Says) -> bool {
        !self.bank.iter().any(|meant| meant.was(one))
    }

    fn buy(&mut self, chance: &mut Chance) {
        let twin = (!self.bank.is_empty() && chance.one_in(3)).then(|| {
            let of = chance.below(self.bank.len());
            self.bank[of].now().clone()
        });
        let corrected = |one: &Says| {
            let mut bank = self.bank.iter();
            bank.any(|meant| meant.was(one) && meant.now() != one)
        };
        let twin = twin.filter(|one| !corrected(one));
        let new = twin.unwrap_or_else(|| {
            loop {
                let made = date(2026, 11, 20 + i8::try_from(chance.below(3)).unwrap());
                let later = i64::try_from(chance.below(2)).unwrap();
                let one = (
                    made,
                    made + Span::new().days(later),
                    chance.amount(),
                    chance.of(&WORDINGS).to_owned(),
                    chance.of(&BUYERS).to_owned(),
                );
                if self.is_new(&one) {
                    break one;
                }
            }
        });
        self.bank.push(Meant {
            versions: vec![new],
            landed: None,
        });
    }

    /// Corrects one thing of a purchase, once between two files that list it.
    fn correct(&mut self, chance: &mut Chance) {
        let at = chance.below(self.bank.len());
        let meant = &self.bank[at];
        if meant.landed.is_some_and(|at| at + 1 < meant.versions.len()) {
            return;
        }
        let mut new = meant.now().clone();
        match chance.below(6) {
            0 => new.1 += Span::new().days(1),
            1 => chance.of(&WORDINGS).clone_into(&mut new.3),
            2 => chance.of(&BUYERS).clone_into(&mut new.4),
            _ => new.2 = chance.amount(),
        }
        if self.is_new(&new) {
            self.bank[at].versions.push(new);
        }
    }

    /// Every purchase of some days, in any order, by its position in the bank.
    fn export(&self, chance: &mut Chance) -> Vec<usize> {
        let mut days: Vec<Date> = self.bank.iter().map(|one| one.now().1).collect();
        let mut listed: Vec<usize> = (0..self.bank.len()).collect();
        if chance.one_in(2) {
            days.sort_unstable();
            let (one, other) = (chance.of(&days), chance.of(&days));
            let within = one.min(other)..=one.max(other);
            listed.retain(|at| within.contains(&self.bank[*at].now().1));
        }
        for at in (1..listed.len()).rev() {
            listed.swap(at, chance.below(at + 1));
        }
        listed
    }

    fn rows(&self, listed: &[usize]) -> Vec<String> {
        let rows = listed.iter().map(|at| row(self.bank[*at].now()));
        rows.collect()
    }

    /// Which of the bank's purchases were ever what both say.
    fn both(&self, one: &Says, other: &Says) -> BTreeSet<usize> {
        let each = self.bank.iter().enumerate();
        let both = each.filter(|(_, meant)| meant.was(one) && meant.was(other));
        both.map(|(at, _)| at).collect()
    }
}

type Purchases = BTreeMap<TransactionId, TransactionRecord>;

/// The purchases that are on the list of possible duplicates, on either side.
fn on_the_list(all: &Purchases) -> BTreeSet<TransactionId> {
    let listing = all
        .values()
        .filter(|one| !one.duplicate_candidates.is_empty());
    listing
        .flat_map(|one| one.duplicate_candidates.iter().copied().chain([one.id]))
        .collect()
}

/// How often each thing happened.
#[derive(Debug, Default)]
struct Happened {
    replaced: usize,
    kept: usize,
    to_check: usize,
    settled: usize,
    dismissed: usize,
    by_hand: usize,
    parted: usize,
    stale: usize,
}

struct Story<'w> {
    world: &'w World,
    cards: [Card; 2],
    bank: ProviderAccountId,
    /// What a person wrote and where, and which of the bank's purchases it may be about: equal
    /// ones are the same to a person too.
    notes: BTreeMap<TransactionId, (String, BTreeSet<usize>)>,
    /// Which of the bank's purchases a person entered by hand.
    entered: BTreeMap<TransactionId, usize>,
    happened: Happened,
}

impl Story<'_> {
    async fn all(&self, card: usize) -> Purchases {
        let all = self.world.purchases(self.cards[card].account).await;
        all.into_iter().map(|one| (one.id, one)).collect()
    }

    async fn preview(&self, card: usize, rows: &[String]) -> Preview {
        let rows: Vec<_> = rows.iter().map(String::as_str).collect();
        let into = Target::Account(self.cards[card].account);
        let preview = self.world.preview(&file(&rows), Some(&into)).await;
        preview.unwrap()
    }

    /// Which of the bank's purchases both are, as far as a person can tell by what they say and
    /// by the notes on them.
    fn same(
        &self,
        card: usize,
        one: (TransactionId, &Says),
        other: (Option<TransactionId>, &Says),
    ) -> BTreeSet<usize> {
        let mut same = self.cards[card].both(one.1, other.1);
        for id in [Some(one.0), other.0].into_iter().flatten() {
            if let Some((_, about)) = self.notes.get(&id) {
                same.retain(|at| about.contains(at));
            }
        }
        same
    }

    /// Merges two that are `same`, whichever way loses nothing. False if neither does.
    async fn merge(
        &mut self,
        one: TransactionId,
        other: TransactionId,
        same: &BTreeSet<usize>,
    ) -> bool {
        let ledger = &self.world.server.ledger;
        for (kept, gone) in [(one, other), (other, one)] {
            let merged = ledger.merge(&self.world.alice, kept, gone, false).await;
            if let Ok(merged) = merged {
                if let Some((_, about)) = self.notes.get_mut(&merged.id) {
                    about.retain(|at| same.contains(at));
                }
                return true;
            }
        }
        false
    }

    /// Imports what `preview` showed. A person who sees a wrong pair keeps both of all, and
    /// merges the right ones. False if the plan no longer held.
    async fn import(
        &mut self,
        chance: &mut Chance,
        card: usize,
        listed: &[usize],
        rows: &[String],
        preview: &Preview,
    ) -> bool {
        let before = self.all(card).await;
        let others = self.all(1 - card).await;
        let first = preview.changed.iter().flat_map(|changed| &changed.first);
        let pairs: BTreeMap<TransactionId, Says> =
            first.map(|one| (one.purchase, shown(&one.new))).collect();
        let right = |id: &TransactionId, new: &Says| {
            let old = before.get(id).map(says);
            old.map_or_else(BTreeSet::new, |old| {
                self.same(card, (*id, &old), (None, new))
            })
        };
        let all_right = pairs.iter().all(|(id, new)| !right(id, new).is_empty());
        let replace = all_right && !chance.one_in(4);
        let text: Vec<_> = rows.iter().map(String::as_str).collect();
        let text = file(&text);
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: &preview.plan,
            content: text.as_bytes(),
            changed: Some(if replace {
                ChangedLines::Replace
            } else {
                ChangedLines::KeepBoth
            }),
            into: Target::Account(self.cards[card].account),
        };
        let world = self.world;
        let done = world.imports.import(&world.alice, &LAYOUT, &request).await;
        let done = match done {
            Err(ImportError::PlanChanged) => return false,
            // Both cards may have bought the very same.
            Err(ImportError::AlreadyIn { account, .. }) => {
                assert_eq!(account, self.cards[1 - card].account);
                return true;
            }
            done => done.unwrap(),
        };
        let after = self.all(card).await;
        assert!(self.all(1 - card).await == others, "another card changed");
        let mut lines: BTreeMap<&String, usize> = BTreeMap::new();
        for row in rows {
            *lines.entry(row).or_default() += 1;
        }
        let its = &mut self.cards[card];
        for (row, count) in &lines {
            let most = its.most.entry((*row).clone()).or_default();
            *most = (*count).max(*most);
        }
        its.files.push(rows.to_vec());
        for at in listed {
            let meant = &mut its.bank[*at];
            meant.landed = Some(meant.versions.len() - 1);
        }
        if done.known {
            assert!(after == before, "a known file changed something");
            return true;
        }
        for (id, new) in &pairs {
            let old = says(&before[id]);
            let records = before.values().flat_map(|one| &one.sources);
            let twins = records.filter(|one| recorded(&one.fields) == old).count();
            let alone = twins == 1 && lines[&row(new)] == 1;
            assert!(alone, "one of two equal ones was chosen");
        }
        let replaced = if replace { pairs.len() } else { 0 };
        let [new, attached, there, _] = counts(&done);
        assert_eq!(usize::try_from(attached).unwrap(), replaced, "replaced");
        assert_eq!(there, preview.already_there, "already there");
        let new = usize::try_from(new).unwrap();
        assert_eq!(after.len(), before.len() + new, "new");
        for (id, old) in &before {
            let now = &after[id];
            let line = pairs.get(id).filter(|_| replace);
            let expected = line.map_or_else(|| says(old), Clone::clone);
            assert!(says(now) == expected, "it shows another line");
            assert!(now.notes == old.notes && now.review == old.review);
        }
        let to_check = after.keys().filter(|id| !before.contains_key(id));
        let to_check = to_check.filter(|id| !after[id].duplicate_candidates.is_empty());
        self.happened.to_check += to_check.count();
        self.happened.replaced += replaced;
        if !replace {
            for (id, new) in &pairs {
                let same = self.same(card, (*id, &says(&before[id])), (None, new));
                let mut landed = after.values().filter(|one| !before.contains_key(&one.id));
                let new = landed.find(|one| says(one) == *new).unwrap().id;
                if !same.is_empty() {
                    assert!(self.merge(*id, new, &same).await, "kept both, then merged");
                }
                self.happened.kept += 1;
            }
        }
        true
    }

    async fn write(&mut self, chance: &mut Chance, card: usize) {
        let all: Vec<_> = self.all(card).await.into_values().collect();
        let one = &all[chance.below(all.len())];
        let alice = &self.world.alice;
        let mut patch = TransactionPatch::default();
        match chance.below(5) {
            0 => patch.review = Some(ReviewStatus::Reviewed),
            1 => patch.assignee = Patch::Set(alice.member),
            2 => patch.payee = Patch::Set("The corner shop".into()),
            _ => {}
        }
        if one.notes.is_none() {
            let note = format!("note {}", self.notes.len());
            patch.notes = Patch::Set(note.clone());
            let mut about = self.cards[card].both(&says(one), &says(one));
            if let Some(entered) = self.entered.get(&one.id) {
                about.retain(|at| at == entered);
            }
            self.notes.insert(one.id, (note, about));
        }
        let ledger = &self.world.server.ledger;
        let written = ledger.update_transaction(alice, one.id, patch).await;
        written.unwrap();
    }

    /// Enters one of the bank's purchases by hand, with a note, unless it is there.
    async fn enter(&mut self, chance: &mut Chance, card: usize) {
        let at = chance.below(self.cards[card].bank.len());
        let meant = &self.cards[card].bank[at];
        if meant.landed.is_some() || self.entered.values().any(|one| *one == at) {
            return;
        }
        let (_, on, minor, ..) = *meant.now();
        let id = self.world.enter(self.cards[card].account, on, minor).await;
        let note = format!("note {}", self.notes.len());
        self.world.note(id, &note).await;
        self.notes.insert(id, (note, BTreeSet::from([at])));
        self.entered.insert(id, at);
        self.happened.by_hand += 1;
    }

    /// Settles what is on the list of possible duplicates, as far as a person can tell.
    async fn settle(&mut self, chance: &mut Chance, card: usize) {
        let store = &self.world.server.store;
        for one in self.all(card).await.into_keys() {
            if chance.one_in(3) {
                continue;
            }
            // An answer to another question may have taken it.
            let Some(one) = self.all(card).await.remove(&one) else {
                continue;
            };
            let mut maybe = false;
            for other in &one.duplicate_candidates {
                let other = store.get_transaction(*other).await.unwrap();
                let by_hand = other.sources.is_empty();
                let mine = says(&one);
                let its = if by_hand { mine.clone() } else { says(&other) };
                maybe |= by_hand || !self.cards[card].both(&mine, &its).is_empty();
                let same = self.same(card, (one.id, &mine), (Some(other.id), &its));
                if !same.is_empty() && self.merge(other.id, one.id, &same).await {
                    self.happened.settled += 1;
                    maybe = true;
                    break;
                }
            }
            if !maybe && !one.duplicate_candidates.is_empty() {
                let ledger = &self.world.server.ledger;
                let asked = &one.duplicate_candidates;
                let told = ledger.dismiss_duplicate(&self.world.alice, one.id, asked);
                told.await.unwrap();
                self.happened.dismissed += 1;
            }
        }
    }

    /// Merges two purchases by mistake, and parts them again.
    async fn mistake(&mut self, chance: &mut Chance, card: usize) {
        let all = self.all(card).await;
        let listed = on_the_list(&all);
        let ids: Vec<_> = all.keys().copied().collect();
        let (one, other) = (chance.of(&ids), chance.of(&ids));
        let single = all[&other].sources.len() == 1 && !all[&other].entered_by_hand;
        if !single || listed.contains(&one) || listed.contains(&other) {
            return;
        }
        let world = self.world;
        let ledger = &world.server.ledger;
        let merged = ledger.merge(&world.alice, one, other, false).await;
        let record = all[&other].sources[0].id;
        if merged.is_err() || merged.unwrap().id != one {
            return;
        }
        let parted = ledger.unmerge(&world.alice, one, record, None).await;
        let parted = parted.unwrap().id;
        let after = self.all(card).await;
        assert!(says(&after[&one]) == says(&all[&one]), "it lost its line");
        assert!(
            says(&after[&parted]) == says(&all[&other]),
            "the other lost its line"
        );
        self.happened.parted += 1;
    }

    /// Closed, the card takes nothing, and a new one is told whose lines a file has.
    async fn close(&mut self, chance: &mut Chance, card: usize) {
        let rows = self.cards[card].rows(&self.cards[card].export(chance));
        let (world, account) = (self.world, self.cards[card].account);
        world.set_closed(account, true).await;
        let text: Vec<_> = rows.iter().map(String::as_str).collect();
        let text = file(&text);
        let refused = world.preview(&text, Some(&Target::Account(account))).await;
        assert_eq!(conflict(refused), "the account is closed");
        let new = world.preview(&text, Some(&new_card())).await.unwrap();
        let told: BTreeSet<_> = new.elsewhere.iter().map(|one| one.account).collect();
        let holding = self.cards.iter().filter(|one| {
            let mut rows = rows.iter();
            rows.any(|row| one.most.contains_key(row))
        });
        let holding: BTreeSet<_> = holding.map(|one| one.account).collect();
        assert!(told == holding, "lines of other cards");
        world.set_closed(account, false).await;
    }

    async fn check(&self, card: usize) {
        let all = self.all(card).await;
        let its = &self.cards[card];
        let records = || all.values().flat_map(|one| &one.sources);
        let distinct: BTreeSet<_> = records().map(|one| &one.provider_txn_id).collect();
        assert_eq!(records().count(), distinct.len(), "a record twice");
        let most = its.most.values().sum::<usize>();
        assert_eq!(distinct.len(), most, "a line lost or twice");
        for one in all.values() {
            let mut records = one.sources.iter().map(|one| recorded(&one.fields));
            assert!(
                records.any(|its| its == says(one)),
                "it shows no line of its own"
            );
        }

        // What is there beyond what the bank's purchases cost is on the list.
        let mut beyond: BTreeMap<Says, usize> = BTreeMap::new();
        for one in all.values() {
            *beyond.entry(says(one)).or_default() += 1;
        }
        for meant in &its.bank {
            if let Some(landed) = meant.landed {
                let left = beyond.get_mut(&meant.versions[landed]);
                let left = left.filter(|left| **left > 0);
                assert!(left.is_some(), "a purchase is lost");
                *left.unwrap() -= 1;
            }
        }
        let listed = on_the_list(&all);
        for (look, _) in beyond.iter().filter(|(_, left)| **left > 0) {
            let mut alike = all.values().filter(|one| says(one) == *look);
            let told = alike.any(|one| listed.contains(&one.id));
            assert!(told, "a purchase counts twice and nobody is told");
        }
    }

    /// Each note is where it was written, on a purchase it is about.
    async fn check_notes(&self) {
        for (id, (note, about)) in &self.notes {
            let one = self.world.server.store.get_transaction(*id).await;
            assert!(one.is_ok(), "a purchase with a note is gone");
            let one = one.unwrap();
            let has = one.notes.as_ref().is_some_and(|text| text.as_str() == note);
            assert!(has, "a note is lost");
            let mut cards = self.cards.iter();
            let its = cards.find(|card| card.account == one.account).unwrap();
            let own = about.iter().any(|at| its.bank[*at].was(&says(&one)));
            assert!(
                own || one.sources.is_empty(),
                "a note is on another purchase"
            );
        }
    }

    /// Previews a file and imports it, now and then after something else happened.
    async fn share(&mut self, chance: &mut Chance, card: usize) {
        let listed = self.cards[card].export(chance);
        let rows = self.cards[card].rows(&listed);
        let preview = self.preview(card, &rows).await;
        let late = chance.one_in(3);
        if late {
            match chance.below(4) {
                0 => self.write(chance, card).await,
                1 => self.settle(chance, card).await,
                2 => self.mistake(chance, card).await,
                _ => {
                    let listed = self.cards[card].export(chance);
                    let rows = self.cards[card].rows(&listed);
                    let shown = self.preview(card, &rows).await;
                    let held = self.import(chance, card, &listed, &rows, &shown).await;
                    assert!(held, "nothing happened since the preview");
                }
            }
        }
        let held = self.import(chance, card, &listed, &rows, &preview).await;
        assert!(late || held, "nothing happened since the preview");
        self.happened.stale += usize::from(!held);
    }

    async fn step(&mut self, chance: &mut Chance) {
        let card = usize::from(chance.one_in(4));
        for _ in 0..chance.below(3) {
            if chance.one_in(2) {
                self.cards[card].buy(chance);
            } else {
                self.cards[card].correct(chance);
            }
        }
        match chance.below(14) {
            0..=6 => self.share(chance, card).await,
            7 | 8 => self.write(chance, card).await,
            9 | 10 => self.settle(chance, card).await,
            11 => self.mistake(chance, card).await,
            12 if card == 0 => self.enter(chance, card).await,
            12 => self.close(chance, card).await,
            _ => {
                let sync = &self.world.server.sync;
                let account = self.cards[card].account;
                let bound = sync.bind(&self.world.alice, self.bank, account).await;
                assert!(matches!(bound, Err(SyncError::Conflict(_))));
                self.close(chance, card).await;
            }
        }
    }
}

/// A new card with a first file.
async fn card(world: &World, chance: &mut Chance, own: &str) -> Card {
    let first = format!("2026-11-20,2026-11-20,{own},,Bought,1.00,Ada");
    let account = world.card(&[&first]).await;
    let made = date(2026, 11, 20);
    let says = (made, made, -100, own.to_owned(), "Ada".to_owned());
    let mut card = Card {
        account,
        bank: vec![Meant {
            versions: vec![says],
            landed: Some(0),
        }],
        files: vec![vec![first.clone()]],
        most: BTreeMap::from([(first, 1)]),
    };
    for _ in 0..=chance.below(4) {
        card.buy(chance);
    }
    card
}

/// Runs one sequence.
async fn live(seed: u64) -> Happened {
    let world = world().await;
    let mut chance = Chance(seed);
    let cards = [
        card(&world, &mut chance, "FIRST").await,
        card(&world, &mut chance, "SECOND").await,
    ];
    let mut story = Story {
        world: &world,
        cards,
        bank: bank_account(&world).await,
        notes: BTreeMap::new(),
        entered: BTreeMap::new(),
        happened: Happened::default(),
    };
    for _ in 0..STEPS {
        world.server.clock.advance(SignedDuration::from_mins(1));
        story.step(&mut chance).await;
        for card in [0, 1] {
            story.check(card).await;
        }
        story.check_notes().await;
    }
    // Every file again, in another order: all of it is there.
    for card in [0, 1] {
        for mut rows in story.cards[card].files.clone() {
            rows.reverse();
            let again = story.preview(card, &rows).await;
            assert_eq!(again.to_add, 0, "a file adds twice");
        }
    }

    // A card that the bank feeds takes none of them.
    let fed = account(&world, "USD").await;
    let bound = world.server.sync.bind(&world.alice, story.bank, fed).await;
    bound.unwrap();
    let (text, into) = (file(&[STORE]), Target::Account(fed));
    let refused = world.preview(&text, Some(&into)).await;
    assert_eq!(conflict(refused), BANK_FEEDS);
    story.happened
}

fn seeds() -> std::ops::Range<u64> {
    let asked = std::env::var("STATEMENT_SEEDS").ok();
    let asked = asked.as_deref().and_then(|asked| {
        let (first, last) = asked.split_once("..")?;
        Some(first.parse().ok()?..last.parse().ok()?)
    });
    asked.unwrap_or(0..30)
}

#[tokio::test]
async fn whatever_the_order_each_purchase_lands_once_with_its_notes() {
    let mut all = Happened::default();
    let mut failed = Vec::new();
    for seed in seeds() {
        // A task of its own, so that the seed is told if it fails.
        let Ok(one) = tokio::spawn(live(seed)).await else {
            failed.push(seed);
            continue;
        };
        all.replaced += one.replaced;
        all.kept += one.kept;
        all.to_check += one.to_check;
        all.settled += one.settled;
        all.dismissed += one.dismissed;
        all.by_hand += one.by_hand;
        all.parted += one.parted;
        all.stale += one.stale;
    }
    assert!(failed.is_empty(), "seeds {failed:?}");
    let seen = [
        all.replaced,
        all.kept,
        all.to_check,
        all.settled,
        all.dismissed,
        all.by_hand,
        all.parted,
        all.stale,
    ];
    let each = seen.iter().all(|count| *count > 0);
    assert!(each, "a kind of step never happened: {all:?}");
}
