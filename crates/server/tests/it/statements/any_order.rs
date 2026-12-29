//! Two cards lived at random: a bank makes purchases, equal ones too, and corrects them, and a
//! person shares files of some days, enters purchases by hand, works on them, settles the list of
//! possible duplicates, and merges two by mistake. The person knows what they bought, and coffer
//! doesn't. After every file:
//!
//! - every purchase that the files showed is there once, or the person has been told;
//! - nothing a person did, and no buyer, has moved to another purchase;
//! - a line is asked about with all it resembles, and only an answer or a file ends a question;
//! - a card costs what its lines say, but for purchases that coffer asked about;
//! - the household's few bills are paid once, by what matching everything again would find, and an
//!   import takes no payment off a bill.
//!
//! The test keeps its own record of what each file listed and of every question asked, so it knows
//! when a merge is rightly refused or made, and who ended a question.
//!
//! Of several equal purchases, the person may merge a correction with the wrong one, and dismiss
//! or never see again what is left. Coffer can't know, so a purchase it asked about may count twice.
//! So may one that an undo kept, if it doesn't resemble what the bank made of it (§5) or in the
//! one gap that §6 accepts. Both are counted.
//!
//! `STATEMENT_SEEDS=<first>..<last>` runs others than the usual ones.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{
    CategoryId, ProviderAccountId, SourceRecordId, StatementImportId, StatementOperationId,
    TransactionId,
};
use coffer_domain::transactions::{Notes, ReviewStatus};
use coffer_server::http::problem::ProblemCode;
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{ImportError, ImportRequest, Preview, Target};
use coffer_store::TransactionRecord;
use jiff::SignedDuration;
use jiff::civil::{Date, date};

use self::bank::{Card, Chance, Listed, Purchases, Says, recorded, row, says, showing};
use self::happened::{Happened, OFTEN};
use self::noted::{Noted, numbered};
use self::questions::{asked_again, assert_asked, questions};
use super::guards::{BANK_FEEDS, account, bank_account, conflict};
use super::kept::{category, part};
use super::{LAYOUT, STORE, TAKE_APART, World, counts, file, new_card, world};

mod answering;
mod bank;
mod happened;
mod noted;
mod passing;
mod plan;
mod questions;
mod undoing;

const STEPS: usize = 36;

/// What a merge of two that one file lists, as they both show now, is refused with.
const REPORTED_APART: &str =
    "both transactions hold a posted record of the same connection: they are distinct purchases";

const MERGED_THOUGH_LISTED: &str = "two that one file lists are merged";

/// A purchase but for what the list of possible duplicates says of it.
fn itself(one: &TransactionRecord) -> TransactionRecord {
    TransactionRecord {
        flags: Vec::new(),
        duplicate_candidates: Vec::new(),
        updated_at: one.created_at,
        ..one.clone()
    }
}

/// What a person did to it.
fn done_to(one: &TransactionRecord) -> impl PartialEq + use<> {
    let categories: Vec<_> = one.splits.iter().map(|split| split.category).collect();
    let payee = one.payee_edited.then(|| one.payee.clone());
    (
        one.notes.clone(),
        one.review,
        one.assignee,
        categories,
        payee,
    )
}

/// Where the line it shows comes among the equal ones of `all`: a file that has so many lists it.
fn number(all: &Purchases, one: &TransactionRecord) -> usize {
    let look = says(one);
    let numbers = |one: &TransactionRecord| -> Vec<usize> {
        let records = one.sources.iter();
        let its = records.filter(|record| recorded(&record.fields) == look);
        its.map(|record| numbered(record.provider_txn_id.as_str()))
            .collect()
    };
    let its = numbers(one).into_iter().min().unwrap();
    let there = all.values().flat_map(numbers);
    there.filter(|number| *number <= its).count()
}

fn text_of(listed: &Listed) -> String {
    let rows: Vec<String> = listed.iter().map(|(_, says)| row(says)).collect();
    file(&rows.iter().map(String::as_str).collect::<Vec<_>>())
}

/// On how many pairs of the list of possible duplicates each purchase is.
fn asked_about(all: &Purchases) -> BTreeMap<TransactionId, usize> {
    let mut asked = BTreeMap::new();
    for one in all.values() {
        for other in &one.duplicate_candidates {
            *asked.entry(one.id).or_default() += 1;
            *asked.entry(*other).or_default() += 1;
        }
    }
    asked
}

/// Why coffer doesn't merge two, whichever is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    /// One file listed both.
    Apart,
    /// A person worked on both.
    Worked,
}

struct Story<'w> {
    world: &'w World,
    owed: plan::Owed,
    cards: [Card; 2],
    bank: ProviderAccountId,
    category: CategoryId,
    notes: BTreeMap<TransactionId, String>,
    /// Which of the bank's purchases a person entered by hand.
    entered: BTreeMap<TransactionId, usize>,
    /// The day and the amount they typed.
    typed: BTreeMap<TransactionId, (Date, i64)>,
    /// The purchases that coffer asked about, answered since or not.
    asked: BTreeSet<TransactionId>,
    noted: Noted,
    happened: Happened,
}

impl Story<'_> {
    /// Checks that whatever left the list of possible duplicates since the last time was ended by
    /// the person or by a file. What is there now.
    async fn watch(&mut self, card: usize) -> Purchases {
        let all = self.with_entered(card).await;
        self.noted.watch(card, &all);
        all
    }

    /// The person takes the line `record` out of `one`: they say that the two are two purchases.
    async fn take_out(
        &mut self,
        card: usize,
        one: TransactionId,
        record: SourceRecordId,
    ) -> TransactionRecord {
        self.watch(card).await;
        let ledger = &self.world.server.ledger;
        let parted = ledger.unmerge(&self.world.alice, one, record, None).await;
        let parted = self.world.one(parted.unwrap().id).await;
        let left = self.world.one(one).await;
        self.noted.told_apart(card, &left, &parted);
        let all = self.with_entered(card).await;
        self.noted.parted(card, &all, (one, parted.id));
        self.watch(card).await;
        parted
    }

    /// Whether, as the test noted it, one file listed the two as two purchases: exactly then
    /// coffer may not merge them.
    fn listed_apart(&self, one: &TransactionRecord, other: &TransactionRecord) -> bool {
        self.noted.lists_both(false, one, other)
    }

    /// Why coffer refused to merge the two. Any other error is a fault, and so is a refusal by a
    /// file that never listed both.
    fn refused(
        &self,
        err: &LedgerError,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) -> Refused {
        match err {
            LedgerError::Invalid(why) if *why == REPORTED_APART => {
                let shown = self.noted.lists_both(true, one, other);
                assert!(shown, "a merge is refused for a file that isn't there");
                Refused::Apart
            }
            LedgerError::Invalid(why) if why.contains(TAKE_APART) => {
                let proven = self.listed_apart(one, other);
                assert!(proven, "a merge is refused for a file that isn't there");
                let shown = self.noted.lists_both(true, one, other);
                assert!(!shown, "nothing of the two is a line of before");
                Refused::Apart
            }
            LedgerError::Conflict(ProblemCode::MergeConflict, _) => Refused::Worked,
            err => panic!("a merge fails: {err}"),
        }
    }

    /// The purchases that hold a line.
    async fn all(&self, card: usize) -> Purchases {
        let all = self.world.purchases(self.cards[card].account).await;
        all.into_iter().map(|one| (one.id, one)).collect()
    }

    /// Those, and the ones entered by hand.
    async fn with_entered(&self, card: usize) -> Purchases {
        let mut all = self.all(card).await;
        for id in self.entered.keys() {
            let one = self.world.one(*id).await;
            if one.account == self.cards[card].account {
                all.insert(*id, one);
            }
        }
        all
    }

    async fn preview(&self, card: usize, listed: &Listed) -> Preview {
        let into = Target::Account(self.cards[card].account);
        let preview = self.world.preview(&text_of(listed), Some(&into)).await;
        preview.unwrap()
    }

    /// Imports what `preview` showed. False if the plan no longer held.
    async fn import(&mut self, card: usize, listed: &Listed, preview: &Preview) -> bool {
        let before = self.all(card).await;
        let there = self.watch(card).await;
        let asked = questions(&there);
        let others = self.all(1 - card).await;
        let text = text_of(listed);
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: &preview.plan,
            content: text.as_bytes(),
            into: Target::Account(self.cards[card].account),
        };
        let world = self.world;
        let paid = plan::links(world).await;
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
        let pays = plan::links(world).await;
        for (id, ..) in paid.difference(&pays) {
            // The link of one on the list waits. If the file answers the last question about it,
            // it is judged by what the purchase shows since (`plan.rs`).
            let waits = |one: &TransactionRecord| !one.duplicate_candidates.is_empty();
            let judged_again = there.get(id).is_some_and(waits) && !waits(&world.one(*id).await);
            assert!(judged_again, "an import takes a payment off");
        }
        let after = self.all(card).await;
        if !done.known {
            self.noted.shared(card, done.receipt.id, &after, listed);
        }
        assert!(self.all(1 - card).await == others, "another card changed");
        for (id, old) in &before {
            let same = after.get(id).is_some_and(|one| itself(one) == itself(old));
            assert!(same, "an import changed a purchase");
        }
        let landed: Vec<_> = after
            .values()
            .filter(|one| !before.contains_key(&one.id))
            .collect();
        let to_check = landed.iter().filter(|one| !one.flags.is_empty()).count();
        if done.known {
            assert!(after == before, "a known file changed something");
        } else {
            let there = preview.already_there;
            assert_eq!(counts(&done), [preview.to_add, there, 0], "the counts");
            assert_eq!(landed.len(), usize::try_from(preview.to_add).unwrap());
            // Those that a person entered by hand are asked about besides.
            assert!(to_check >= usize::try_from(preview.to_check).unwrap());
            for one in &landed {
                assert_asked(one, listed, &before);
            }
        }
        let now = self.watch(card).await;
        self.noted.none_proven(card, &now);
        let asks = questions(&now);
        // A file answers a question only by listing both purchases, each as it is.
        let lists = |id: &TransactionId| {
            let one = after.get(id);
            one.is_some_and(|one| listed.iter().any(|(_, look)| *look == says(one)))
        };
        let mut answered = asked.difference(&asks);
        let proven = answered.all(|(one, other)| lists(one) && lists(other));
        assert!(proven, "an import answers a question");
        let asks = asks.into_iter();
        self.asked
            .extend(asks.flat_map(|(one, other)| [one, other]));
        self.happened.to_check += to_check;

        let receipt = &done.receipt;
        let told = [&*receipt.merged_but_two, &*receipt.listed_as_before].concat();
        let looks: BTreeSet<&Says> = listed.iter().map(|(_, says)| says).collect();
        let short = looks.iter().any(|look| {
            let lines = listed.iter().filter(|(_, says)| says == *look).count();
            showing(&after, look) < lines
        });
        assert_eq!(short, !told.is_empty(), "told of a line that isn't there");
        self.cards[card].land(listed.clone());
        self.part(card, &told).await;
        self.check(card).await;
        true
    }

    /// A receipt says that `told` may be two purchases each: the person, who bought them, takes
    /// out the lines that no purchase shows.
    async fn part(&mut self, card: usize, told: &[TransactionId]) {
        for id in told {
            let one = self.world.one(*id).await;
            for record in &one.sources {
                let look = recorded(&record.fields);
                let all = self.all(card).await;
                let its = &self.cards[card];
                let there = showing(&all, &look) + self.noted.hidden(card, its, &all, &look);
                if there >= its.told_of(&look) {
                    continue;
                }
                let parted = self.take_out(card, *id, record.id).await;
                assert!(says(&parted) == look, "the other lost its line");
                let left = self.world.one(*id).await;
                assert!(says(&left) == says(&one), "it lost its line");
                assert!(done_to(&left) == done_to(&one), "it lost its notes");
                self.happened.told += 1;
            }
        }
    }

    /// Does something to a purchase, and always leaves a note.
    async fn work_on(&mut self, chance: &mut Chance, card: usize) {
        let all: Vec<_> = self.all(card).await.into_values().collect();
        if all.is_empty() {
            return;
        }
        let one = chance.of(&all);
        let alice = &self.world.alice;
        let mut patch = TransactionPatch::default();
        match chance.below(5) {
            0 => patch.review = Some(ReviewStatus::Reviewed),
            1 => patch.assignee = Patch::Set(alice.member.into()),
            2 => patch.payee = Patch::Set("The corner shop".into()),
            3 => patch.splits = Some(vec![part(self.category, one.amount_minor)]),
            _ => {}
        }
        if one.notes.is_none() {
            let note = format!("note {}", self.notes.len());
            patch.notes = Patch::Set(note.clone());
            self.notes.insert(one.id, note);
        }
        let ledger = &self.world.server.ledger;
        let written = ledger.update_transaction(alice, one.id, patch).await;
        written.unwrap();
    }

    /// One of the bank's purchases that the person entered by hand, that costs another amount by
    /// now, and that no file lists so yet: they may enter it once more.
    fn typed_before(&self, card: usize) -> Option<usize> {
        let bank = &self.cards[card].bank;
        let typed_so = |at: usize, minor: i64| {
            let mut typed = self.entered.iter();
            typed.any(|(id, one)| *one == at && self.typed[id].1 == minor)
        };
        let mut before = self.entered.values().copied();
        before.find(|at| {
            let meant = &bank[*at];
            let listed = meant
                .landed
                .is_some_and(|on| on + 1 == meant.versions.len());
            !listed && !typed_so(*at, meant.now().2)
        })
    }

    /// Enters one of the bank's purchases by hand, with a note, unless it is there: now and then
    /// one entered before, at the amount it costs since.
    async fn enter(&mut self, chance: &mut Chance, card: usize) {
        let at = chance.below(self.cards[card].bank.len());
        let again = self.typed_before(card);
        let at = again.unwrap_or(at);
        let meant = &self.cards[card].bank[at];
        let there = meant.seen || self.entered.values().any(|one| *one == at);
        if again.is_none() && there {
            return;
        }
        self.happened.typed_again += usize::from(again.is_some());
        let (_, on, minor, ..) = *meant.now();
        let id = self.world.enter(self.cards[card].account, on, minor).await;
        let note = format!("note {}", self.notes.len());
        self.world.note(id, &note).await;
        self.notes.insert(id, note);
        self.entered.insert(id, at);
        self.typed.insert(id, (on, minor));
        self.happened.by_hand += 1;
    }

    /// Merges two purchases by mistake, and parts them at once or when a file tells.
    async fn mistake(&mut self, chance: &mut Chance, card: usize) {
        let all = self.all(card).await;
        let listed = asked_about(&self.with_entered(card).await);
        let ids: Vec<_> = all.keys().copied().collect();
        if ids.is_empty() {
            return;
        }
        let (one, other) = (chance.of(&ids), chance.of(&ids));
        let single = all[&other].sources.len() == 1 && !all[&other].entered_by_hand;
        if one == other || !single || listed.contains_key(&one) || listed.contains_key(&other) {
            return;
        }
        let apart = self.listed_apart(&all[&one], &all[&other]);
        let ledger = &self.world.server.ledger;
        let merged = ledger.merge(&self.world.alice, one, other, false).await;
        if let Err(err) = &merged {
            self.refused(err, &all[&one], &all[&other]);
        }
        assert!(merged.is_err() || !apart, "{MERGED_THOUGH_LISTED}");
        if merged.is_err() || merged.unwrap().id != one {
            return;
        }
        if chance.one_in(2) {
            let everything = self.cards[card].all();
            let preview = self.preview(card, &everything).await;
            let held = self.import(card, &everything, &preview).await;
            assert!(held, "nothing happened since the preview");
            return;
        }
        let record = all[&other].sources[0].id;
        let parted = self.take_out(card, one, record).await;
        let left = self.world.one(one).await;
        assert!(says(&left) == says(&all[&one]), "it lost its line");
        assert!(says(&parted) == says(&all[&other]), "the other lost it");
        self.happened.parted += 1;
    }

    /// Closed, the card takes nothing, and a new one is told whose lines a file has.
    async fn close(&mut self, chance: &mut Chance, card: usize) {
        let listed = self.cards[card].export(chance);
        let (world, account) = (self.world, self.cards[card].account);
        world.set_closed(account, true).await;
        let text = text_of(&listed);
        let refused = world.preview(&text, Some(&Target::Account(account))).await;
        assert_eq!(conflict(refused), "the account is closed");
        let new = world.preview(&text, Some(&new_card())).await.unwrap();
        let told: BTreeSet<_> = new.elsewhere.iter().map(|one| one.account).collect();
        let holding = self.cards.iter().enumerate().filter(|(at, one)| {
            let mut lines = listed.iter();
            lines.any(|(_, says)| one.most(says) + self.noted.kept_saying(*at, says) > 0)
        });
        let holding: BTreeSet<_> = holding.map(|(_, one)| one.account).collect();
        assert!(told == holding, "lines of other cards");
        world.set_closed(account, false).await;
    }

    /// Whether the bank corrected what the one says to what the other says, and neither the person
    /// nor a file said that they are two. If so, whether they resemble each other: one that the
    /// bank corrected twice between two files may look like nothing that was there, and a file has
    /// no reason to list what cleared on another day (§5).
    fn may_count_twice(
        &self,
        card: usize,
        one: &TransactionRecord,
        other: &TransactionRecord,
    ) -> Option<bool> {
        let its = &self.cards[card];
        let (look, other_look) = (says(one), says(other));
        let may = look != other_look
            && (its.corrected(&look, &other_look) || its.corrected(&other_look, &look))
            && !self.noted.are_apart(one, other)
            && !self.noted.lists_both(true, one, other);
        if !may {
            return None;
        }
        let files = self.noted.files(card, false);
        let listing = |look: &Says| -> Vec<&Listed> {
            let its = files.iter().map(|file| &file.listed);
            its.filter(|listed| listed.iter().any(|(_, says)| says == look))
                .collect()
        };
        let (its, others) = (listing(&look), listing(&other_look));
        Some(asked_again(&look, &its, &other_look, &others))
    }

    async fn check(&mut self, card: usize) {
        let all = self.all(card).await;
        let (mut never_asked, mut unlike) = (0, 0);
        let its = &self.cards[card];
        let mut records: BTreeMap<Says, usize> = BTreeMap::new();
        for one in all.values() {
            let lines: Vec<_> = one.sources.iter().map(|it| recorded(&it.fields)).collect();
            assert!(lines.contains(&says(one)), "it shows no line of its own");
            for line in lines {
                *records.entry(line).or_default() += 1;
            }
        }
        let lines = its.files.iter().flatten().map(|(_, says)| says);
        let lines: BTreeSet<&Says> = lines.chain(self.noted.kept_looks(card)).collect();
        assert_eq!(records.len(), lines.len(), "a line of no file");
        self.noted.check(card, &all);
        for look in lines {
            let owed = its.most(look) + self.noted.kept_saying(card, look);
            assert_eq!(records.get(look), Some(&owed), "a line's records");
            let (shown, told) = (showing(&all, look), its.told_of(look));
            let hidden = self.noted.hidden(card, its, &all, look);
            assert!(shown + hidden >= told, "a purchase is lost");
            let alike = all.values().filter(|one| says(one) == *look);
            let (mut known, mut unasked) = (0, 0);
            for one in alike {
                if self.asked.contains(&one.id) || self.noted.was_asked(one) {
                    known += 1;
                } else if self.noted.shows_kept(card, one) {
                    // No file says it, so it is one more than these tell of, but it counts twice
                    // only beside another that may be the same purchase.
                    let may = all.values().filter_map(|other| {
                        let resemble = self.may_count_twice(card, one, other)?;
                        Some((resemble, other))
                    });
                    let (twice, not_alike): (Vec<_>, Vec<_>) =
                        may.partition(|(resemble, _)| *resemble);
                    unlike += not_alike.len();
                    let mut twice = twice.into_iter().map(|(_, other)| other);
                    let first = twice.next();
                    let ruled = |other| self.noted.were_left_alone(one, other);
                    if first.is_none_or(ruled) && twice.all(ruled) {
                        known += 1;
                        unasked += usize::from(first.is_some());
                    }
                }
            }
            assert!(shown <= told + known, "one counts twice, never asked about");
            never_asked += unasked;
        }
        self.happened.never_asked += never_asked;
        self.happened.unlike += unlike;
        for (id, note) in &self.notes {
            let one = self.world.server.store.get_transaction(*id).await;
            let has = one.is_ok_and(|one| one.notes.as_ref().map(Notes::as_str) == Some(note));
            assert!(has, "a note is lost");
        }
    }

    /// Previews a file and imports it, now and then after something else happened.
    async fn share(&mut self, chance: &mut Chance, card: usize) {
        let listed = self.cards[card].export(chance);
        let preview = self.preview(card, &listed).await;
        let late = chance.one_in(3);
        if late {
            // On the heap: whatever happens meanwhile is as large as a step of its own.
            Box::pin(self.meanwhile(chance, card)).await;
        }
        let held = self.import(card, &listed, &preview).await;
        assert!(late || held, "nothing happened since the preview");
        self.happened.stale += usize::from(!held);
    }

    /// Something between a file's preview and its import.
    async fn meanwhile(&mut self, chance: &mut Chance, card: usize) {
        match chance.below(5) {
            0 => self.work_on(chance, card).await,
            1 => self.settle(chance, card).await,
            2 => self.mistake(chance, card).await,
            3 => self.take_back(chance, card, false).await,
            _ => {
                let other = self.cards[card].export(chance);
                let shown = self.preview(card, &other).await;
                let held = self.import(card, &other, &shown).await;
                assert!(held, "nothing happened since the preview");
            }
        }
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
        match chance.below(23) {
            0..=6 | 22 => Box::pin(self.share(chance, card)).await,
            7 | 8 => self.work_on(chance, card).await,
            9 | 10 | 21 => self.settle(chance, card).await,
            11 | 18 | 19 => self.mistake(chance, card).await,
            12 if card == 0 => self.enter(chance, card).await,
            12 => self.close(chance, card).await,
            13 | 14 => self.take_back(chance, card, true).await,
            15 | 16 => self.share_again(chance, card).await,
            17 => self.delete(chance, card).await,
            // Once nothing is left of any statement, a bank may feed it.
            _ if self.all(card).await.is_empty() => {}
            _ => {
                let sync = &self.world.server.sync;
                let account = self.cards[card].account;
                let bound = sync.bind(&self.world.alice, self.bank, account).await;
                assert!(matches!(bound, Err(SyncError::Conflict(_))));
                self.close(chance, card).await;
            }
        }
        self.check(card).await;
        self.watch(card).await;
        self.happened.paid += plan::check(self.world, &self.owed, &self.noted.taken_from).await;
    }
}

/// A new card with a first file, and the import of that one.
async fn card(world: &World, chance: &mut Chance, own: &str) -> (Card, StatementImportId) {
    let made = date(2026, 11, 20);
    let first = (made, made, -100, own.to_owned(), "Ada".to_owned());
    let done = world.import(&file(&[&row(&first)]), &new_card()).await;
    let card = Card::new(chance, done.receipt.account, first);
    (card, done.receipt.id)
}

/// Runs one sequence.
async fn live(seed: u64) -> Happened {
    let world = world().await;
    let mut chance = Chance(seed);
    let (one, first) = card(&world, &mut chance, "FIRST").await;
    let (other, second) = card(&world, &mut chance, "SECOND").await;
    let cards = [one, other];
    let food = category(&world, "Food").await;
    let mut story = Story {
        world: &world,
        owed: plan::owe(&world, food).await,
        cards,
        bank: bank_account(&world).await,
        category: food,
        notes: BTreeMap::new(),
        entered: BTreeMap::new(),
        typed: BTreeMap::new(),
        asked: BTreeSet::new(),
        noted: Noted::default(),
        happened: Happened::default(),
    };
    for (card, import) in [first, second].into_iter().enumerate() {
        let first = story.all(card).await;
        let listed = story.cards[card].files[0].clone();
        story.noted.shared(card, import, &first, &listed);
    }
    // The clock goes on, stands still or goes back a minute: none of it says what came last.
    let mut clock = Chance(!seed);
    let mut passing = Chance(seed.rotate_left(32));
    for _ in 0..STEPS {
        let minutes = i64::try_from(clock.below(3)).unwrap() - 1;
        let by = SignedDuration::from_mins(minutes);
        world.server.clock.advance(by);
        Box::pin(story.step(&mut chance)).await;
        if passing.one_in(3) {
            Box::pin(story.pass_through(&mut passing, 0)).await;
        }
    }
    // Every file again, in another order: all of it is there.
    for card in [0, 1] {
        for mut listed in story.cards[card].files.clone() {
            listed.reverse();
            let again = story.preview(card, &listed).await;
            assert_eq!(again.to_add, 0, "a file adds twice");
        }
    }

    // Once every question is answered no link waits, so none is excused any more.
    story.answer_all().await;
    plan::check(&world, &story.owed, &BTreeSet::new()).await;

    // A card that the bank feeds takes none of them.
    let fed = account(&world, "USD").await;
    let bound = world.server.sync.bind(&world.alice, story.bank, fed).await;
    bound.unwrap();
    let (text, into) = (file(&[STORE]), Target::Account(fed));
    let refused = world.preview(&text, Some(&into)).await;
    assert_eq!(conflict(refused), BANK_FEEDS);
    story.happened.moved = story.noted.moved;
    story.happened
}

fn seeds() -> Vec<u64> {
    let asked = std::env::var("STATEMENT_SEEDS").ok();
    let asked = asked.as_deref().and_then(|asked| {
        let (first, last) = asked.split_once("..")?;
        Some((first.parse().ok()?..last.parse().ok()?).collect())
    });
    asked.unwrap_or_else(|| (100..120).collect())
}

/// The seeds are shared out between this many tests. For each, the kinds of step that its usual
/// seeds never come to: any other has to happen there, and each kind has to in one of them.
const PARTS: [&[&str]; 4] = [
    &["by_hand"],
    &["asked_again", "by_hand", "undo_stale"],
    &["asked_again", "kept"],
    &["by_hand", "told"],
];

#[test]
fn every_kind_of_step_has_to_happen_in_some_part() {
    for kind in OFTEN {
        let asserted = PARTS.iter().any(|lacks| !lacks.contains(&kind));
        assert!(asserted, "no part has to come to {kind}");
    }
}

#[expect(
    clippy::print_stdout,
    reason = "how often the check excused two that count twice is read, not asserted"
)]
async fn a_part_holds(part: usize) {
    let mut all = Happened::default();
    let mut failed = Vec::new();
    for seed in seeds().into_iter().skip(part).step_by(PARTS.len()) {
        // A task of its own, so that the seed is told if it fails.
        let Ok(one) = tokio::spawn(live(seed)).await else {
            failed.push(seed);
            continue;
        };
        all.add(one);
    }
    println!("{all:?}");
    assert!(failed.is_empty(), "seeds {failed:?}");
    let mut never = all.never();
    never.retain(|kind| !PARTS[part].contains(kind));
    assert!(never.is_empty(), "never happened: {never:?} in {all:?}");
}

/// One test for each part, so that they run side by side.
macro_rules! parts {
    ($($name:ident = $part:literal),+ $(,)?) => {
        $(
            #[tokio::test]
            async fn $name() {
                a_part_holds($part).await;
            }
        )+

        #[test]
        fn every_part_has_its_test() {
            assert_eq!([$($part),+], std::array::from_fn::<usize, { PARTS.len() }, _>(|part| part));
        }
    };
}

parts! {
    whatever_the_order_each_purchase_lands_once_with_its_notes_part_1 = 0,
    whatever_the_order_each_purchase_lands_once_with_its_notes_part_2 = 1,
    whatever_the_order_each_purchase_lands_once_with_its_notes_part_3 = 2,
    whatever_the_order_each_purchase_lands_once_with_its_notes_part_4 = 3,
}
