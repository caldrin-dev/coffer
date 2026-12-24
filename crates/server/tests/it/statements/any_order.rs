//! Random files, edits, merges, un-merges, bindings and closings of one card, in any order: each
//! line lands as often as one file lists it, nothing changes that wasn't shown, and what a
//! person wrote stays on the purchase they wrote it on.
//!
//! `STATEMENT_SEEDS=<first>..<last>` runs others than the usual ones.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{AccountId, ProviderAccountId, StatementOperationId, TransactionId};
use coffer_domain::transactions::ReviewStatus;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{
    ChangedLines, ImportError, ImportRequest, Pick, Preview, Shown, Target,
};
use coffer_store::TransactionRecord;
use jiff::civil::date;

use super::guards::{BANK_FEEDS, account, bank_account, conflict};
use super::{LAYOUT, STORE, World, counts, file, new_card, world};

const STEPS: usize = 14;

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

    /// A line out of few, so that many are equal or nearly so.
    fn line(&mut self) -> String {
        let made = 20 + self.below(2);
        let cleared = made + self.below(2);
        let wording = ["CAFE", "STORE"][self.below(2)];
        let amount = ["12.00", "14.40"][self.below(2)];
        let buyer = ["Ada", "Bea", "Ada", "Bea", ""][self.below(5)];
        format!("2026-11-{made},2026-11-{cleared},{wording},,Bought,{amount},{buyer}")
    }

    /// The lines of a file: new ones, or those of an earlier one with some gone, some changed
    /// and some more, in any order.
    fn rows(&mut self, files: &[Vec<String>]) -> Vec<String> {
        let mut rows = Vec::new();
        if !files.is_empty() && !self.one_in(4) {
            for row in &files[self.below(files.len())] {
                match self.below(6) {
                    0 => {}
                    1 => rows.push(row.replace("12.00", "14.40")),
                    2 => rows.push(row.replace("Ada", "Bea")),
                    _ => rows.push(row.clone()),
                }
            }
        }
        for _ in 0..self.below(3) {
            rows.push(self.line());
        }
        if rows.is_empty() {
            rows.push(self.line());
        }
        match self.below(3) {
            0 => rows.reverse(),
            1 => rows.sort(),
            _ => {}
        }
        rows
    }
}

/// What a purchase shows: the day made, the day cleared, the amount, the wording, the buyer.
type Says = (String, String, i64, String, String);

fn says(one: &TransactionRecord) -> Says {
    let buyer = one.buyer.as_ref().map(|one| one.as_str().to_owned());
    (
        one.transacted_on.unwrap().to_string(),
        one.posted_on.to_string(),
        one.amount_minor,
        one.raw_description.as_str().to_owned(),
        buyer.unwrap_or_default(),
    )
}

fn shown(one: &Shown) -> Says {
    (
        one.made_on.unwrap().to_string(),
        one.cleared_on.to_string(),
        one.amount_minor,
        one.description.clone(),
        one.buyer.clone().unwrap_or_default(),
    )
}

fn row_says(row: &str) -> Says {
    let cells: Vec<_> = row.split(',').collect();
    let minor: i64 = cells[5].replace('.', "").parse().unwrap();
    let [made, cleared, wording, buyer] = [0, 1, 2, 6].map(|at: usize| cells[at].to_owned());
    (made, cleared, -minor, wording, buyer)
}

fn records(one: &TransactionRecord) -> BTreeSet<String> {
    let sources = one.sources.iter();
    sources.map(|one| one.provider_txn_id.clone()).collect()
}

type Purchases = BTreeMap<TransactionId, TransactionRecord>;

/// The purchases that hold a line of `rows`. The file may list fewer of them: leaving those out
/// only looks at less.
fn listed(rows: &[String], all: &Purchases) -> BTreeSet<TransactionId> {
    let lines: BTreeSet<Says> = rows.iter().map(|row| row_says(row)).collect();
    let holds = |one: &&TransactionRecord| {
        one.sources.iter().any(|source| {
            let fields = &source.fields;
            let buyer = fields.buyer.as_ref().map(|one| one.as_str().to_owned());
            lines.contains(&(
                fields.transacted_on.unwrap().to_string(),
                fields.posted_on.to_string(),
                fields.amount_minor,
                fields.description.as_str().to_owned(),
                buyer.unwrap_or_default(),
            ))
        })
    };
    all.values().filter(holds).map(|one| one.id).collect()
}

/// Whether `preview` leaves a person's work to chance: a purchase it pairs, and one it says
/// nothing of that looks the same, or that looks the same but for the right buyer.
fn left_to_chance(preview: &Preview, before: &Purchases, there: &BTreeSet<TransactionId>) -> bool {
    let Some(changed) = &preview.changed else {
        return false;
    };
    let paired: BTreeSet<_> = changed.first.iter().map(|one| one.purchase).collect();
    changed.first.iter().any(|pair| {
        let old = &before[&pair.purchase];
        let mut free = before
            .values()
            .filter(|one| !paired.contains(&one.id) && !there.contains(&one.id));
        free.any(|other| {
            let (mut mine, its) = (says(old), says(other));
            let twins = mine == its && (old.is_someones() || other.is_someones());
            let new = shown(&pair.new).4;
            let another = mine.4 != new && its.4 == new;
            mine.4.clone_from(&its.4);
            twins || (another && mine == its)
        })
    })
}

/// How often each thing happened.
#[derive(Default)]
struct Happened {
    replaced: usize,
    asked: usize,
    merged: usize,
    parted: usize,
    stale: usize,
}

/// What happened in a sequence, as far as coffer has to answer for it.
struct Story<'w> {
    world: &'w World,
    card: AccountId,
    bank: ProviderAccountId,
    files: Vec<Vec<String>>,
    /// Of each line, the most that one file listed.
    most: BTreeMap<String, usize>,
    /// Of each note, the records its purchase held when it was written, less those un-merged.
    notes: BTreeMap<String, BTreeSet<String>>,
    /// The purchases a person merged or parted.
    touched: BTreeSet<TransactionId>,
    happened: Happened,
}

impl Story<'_> {
    async fn all(&self) -> Purchases {
        let all = self.world.purchases(self.card).await.into_iter();
        all.map(|one| (one.id, one)).collect()
    }

    async fn preview(&self, rows: &[String]) -> Preview {
        let rows: Vec<_> = rows.iter().map(String::as_str).collect();
        let into = Target::Account(self.card);
        let preview = self.world.preview(&file(&rows), Some(&into)).await;
        preview.unwrap()
    }

    /// Imports `rows` as `preview` showed it, and compares what changed with what it said. False
    /// if the plan no longer held.
    async fn import(&mut self, chance: &mut Chance, rows: &[String], preview: &Preview) -> bool {
        let before = self.all().await;
        let mut picks = Vec::new();
        let mut pairs: BTreeMap<TransactionId, Says> = BTreeMap::new();
        let replace = chance.one_in(2);
        if replace && let Some(changed) = &preview.changed {
            let first = changed.first.iter();
            pairs.extend(first.map(|one| (one.purchase, shown(&one.new))));
            for set in &changed.unclear {
                let mut left = set.purchases.clone();
                for (entry, new) in &set.entries {
                    let at = chance.below(left.len() + 1);
                    let replaces = (at < left.len()).then(|| left.remove(at).0);
                    pairs.extend(replaces.map(|one| (one, shown(new))));
                    picks.push(Pick {
                        entry: entry.clone(),
                        replaces,
                    });
                }
            }
        }
        let choice = if replace {
            ChangedLines::Replace
        } else {
            ChangedLines::KeepBoth
        };
        let text: Vec<_> = rows.iter().map(String::as_str).collect();
        let text = file(&text);
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: &preview.plan,
            content: text.as_bytes(),
            changed: Some(choice),
            picks: &picks,
            into: Target::Account(self.card),
        };
        let world = self.world;
        let done = world.imports.import(&world.alice, &LAYOUT, &request).await;
        if matches!(done, Err(ImportError::PlanChanged)) {
            return false;
        }
        let done = done.unwrap();
        let after = self.all().await;
        let mut lines: BTreeMap<&String, usize> = BTreeMap::new();
        for row in rows {
            *lines.entry(row).or_default() += 1;
        }
        for (row, count) in lines {
            let most = self.most.entry(row.clone()).or_default();
            *most = count.max(*most);
        }
        self.files.push(rows.to_vec());
        if done.known {
            assert!(after == before, "a known file changed something");
            return true;
        }
        let [new, replaced, there, _] = counts(&done);
        let new = usize::try_from(new).unwrap();
        assert_eq!(usize::try_from(replaced).unwrap(), pairs.len(), "replaced");
        assert_eq!(there, preview.already_there, "already there");
        assert_eq!(after.len(), before.len() + new, "new");
        for (id, old) in &before {
            let now = &after[id];
            match pairs.get(id) {
                Some(line) => assert!(says(now) == *line, "it shows another line"),
                None => assert!(now == old, "a purchase nobody named changed"),
            }
        }
        self.happened.asked += picks.len();
        self.happened.replaced += pairs.len();
        true
    }

    async fn write(&mut self, chance: &mut Chance) {
        let all: Vec<_> = self.all().await.into_values().collect();
        let one = &all[chance.below(all.len())];
        let alice = &self.world.alice;
        let note = format!("note {}", self.notes.len());
        let mut patch = TransactionPatch::default();
        match chance.below(6) {
            0 => patch.review = Some(ReviewStatus::Reviewed),
            1 => patch.assignee = Patch::Set(alice.member),
            // Said to be nobody's, which is an answer too.
            2 => patch.assignee = Patch::Clear,
            3 => patch.payee = Patch::Set("The corner shop".into()),
            _ if one.notes.is_none() => {
                patch.notes = Patch::Set(note.clone());
                self.notes.insert(note, records(one));
            }
            _ => {}
        }
        let ledger = &self.world.server.ledger;
        let written = ledger.update_transaction(alice, one.id, patch).await;
        written.unwrap();
    }

    async fn merge(&mut self, chance: &mut Chance) {
        let all: Vec<_> = self.all().await.into_values().collect();
        let one = &all[chance.below(all.len())];
        let other = &all[chance.below(all.len())];
        let ledger = &self.world.server.ledger;
        let merged = ledger
            .merge(&self.world.alice, one.id, other.id, false)
            .await;
        let after = self.all().await;
        let gone = usize::from(merged.is_ok());
        assert_eq!(after.len() + gone, all.len(), "purchases after a merge");
        if merged.is_ok() {
            self.happened.merged += 1;
            self.touched.insert(one.id);
            assert!(!other.is_someones(), "work was merged away");
            let mut both = records(one);
            both.extend(records(other));
            assert!(records(&after[&one.id]) == both, "a merge lost a record");
        }
    }

    async fn part(&mut self, chance: &mut Chance) {
        let mut all: Vec<_> = self.all().await.into_values().collect();
        all.retain(|one| one.sources.len() > 1);
        if all.is_empty() {
            return;
        }
        let one = &all[chance.below(all.len())];
        let record = &one.sources[chance.below(one.sources.len())];
        let ledger = &self.world.server.ledger;
        let parted = ledger
            .unmerge(&self.world.alice, one.id, record.id, None)
            .await;
        self.touched.extend([one.id, parted.unwrap().id]);
        self.happened.parted += 1;
        if let Some(text) = &one.notes {
            let on = self.notes.get_mut(text.as_str()).unwrap();
            on.remove(&record.provider_txn_id);
            if on.is_empty() {
                // Written on that one alone, it stays with what was merged with it since.
                *on = records(one);
                on.remove(&record.provider_txn_id);
            }
        }
    }

    /// Closed, the card takes nothing and isn't proposed, and what a preview for a new card says
    /// doesn't hold once it is open again.
    async fn close(&mut self, chance: &mut Chance) {
        let rows = chance.rows(&self.files);
        let world = self.world;
        world.set_closed(self.card, true).await;
        let rows: Vec<_> = rows.iter().map(String::as_str).collect();
        let text = file(&rows);
        let into = Target::Account(self.card);
        let refused = world.preview(&text, Some(&into)).await;
        assert_eq!(conflict(refused), "the account is closed");
        let new = world.preview(&text, None).await.unwrap();
        assert!(new.account.is_none());
        let held = rows.iter().any(|row| self.most.contains_key(*row));
        assert_eq!(!new.elsewhere.is_empty(), held, "lines of another card");
        world.set_closed(self.card, false).await;
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: &new.plan,
            content: text.as_bytes(),
            changed: None,
            picks: &[],
            into: new_card(),
        };
        let stale = world.imports.import(&world.alice, &LAYOUT, &request).await;
        let refused = matches!(
            stale,
            Err(ImportError::PlanChanged | ImportError::AlreadyIn { .. })
        );
        assert!(refused, "a second card");
    }

    async fn check(&self) {
        let all = self.all().await;
        let held: Vec<_> = all.values().flat_map(records).collect();
        let distinct: BTreeSet<_> = held.iter().collect();
        assert_eq!(held.len(), distinct.len(), "a record twice");
        let most = self.most.values().sum::<usize>();
        assert_eq!(held.len(), most, "a line lost or twice");
        for (note, on) in &self.notes {
            let has = |one: &&TransactionRecord| {
                one.notes.as_ref().is_some_and(|text| text.as_str() == note)
            };
            let its: Vec<_> = all.values().filter(has).collect();
            assert_eq!(its.len(), 1, "a note lost or twice");
            let there = !records(its[0]).is_disjoint(on);
            assert!(there, "a note is on another purchase");
        }
        let store = &self.world.server.store;
        let feed = self.world.feed(self.card).await.id;
        let mut tx = store.begin_read().await.unwrap();
        let days = (date(2026, 11, 1), date(2026, 12, 31));
        let read = tx.statement_purchases(self.card, feed, days).await.unwrap();
        assert_eq!(read.len(), all.len(), "purchases read");
        for one in read {
            let record = &all[&one.transaction];
            assert_eq!(one.someones, record.is_someones(), "whose work it is");
            let shown = record.sources.iter().find(|source| source.id == one.shown);
            let shown = &shown.unwrap().fields;
            let same = shown.buyer == record.buyer && shown.amount_minor == record.amount_minor;
            assert!(same, "another record than the one shown");
            if !self.touched.contains(&one.transaction) {
                let merged = tx.merged_from_statements(one.transaction).await.unwrap();
                assert!(!merged, "a merge nobody made");
            }
        }
    }

    /// Previews a file and imports it, now and then after something else happened.
    async fn share(&mut self, chance: &mut Chance) {
        let rows = chance.rows(&self.files);
        let preview = self.preview(&rows).await;
        let before = self.all().await;
        let there = listed(&rows, &before);
        let chosen = left_to_chance(&preview, &before, &there);
        assert!(!chosen, "a person's work was left to chance");
        let late = chance.one_in(3);
        if late {
            match chance.below(4) {
                0 => self.write(chance).await,
                1 => self.merge(chance).await,
                2 => self.part(chance).await,
                _ => {
                    let others = chance.rows(&self.files);
                    let shown = self.preview(&others).await;
                    assert!(self.import(chance, &others, &shown).await);
                }
            }
        }
        let held = self.import(chance, &rows, &preview).await;
        assert!(late || held, "nothing happened since the preview");
        self.happened.stale += usize::from(!held);
    }

    async fn step(&mut self, chance: &mut Chance) {
        match chance.below(12) {
            0..=4 => self.share(chance).await,
            5 | 6 => self.write(chance).await,
            7 | 8 => self.merge(chance).await,
            9 => self.part(chance).await,
            10 => self.close(chance).await,
            _ => {
                let sync = &self.world.server.sync;
                let bound = sync.bind(&self.world.alice, self.bank, self.card).await;
                assert!(matches!(bound, Err(SyncError::Conflict(_))));
            }
        }
    }
}

/// Runs one sequence.
async fn live(seed: u64) -> Happened {
    let world = world().await;
    let mut chance = Chance(seed);
    let first: Vec<String> = (0..=chance.below(4)).map(|_| chance.line()).collect();
    let rows: Vec<_> = first.iter().map(String::as_str).collect();
    let card = world.card(&rows).await;
    let mut most = BTreeMap::new();
    for row in &first {
        *most.entry(row.clone()).or_default() += 1;
    }
    let mut story = Story {
        world: &world,
        card,
        bank: bank_account(&world).await,
        files: vec![first.clone()],
        most,
        notes: BTreeMap::new(),
        touched: BTreeSet::new(),
        happened: Happened::default(),
    };
    for _ in 0..STEPS {
        story.step(&mut chance).await;
        story.check().await;
    }
    // Every file again, in another order: all of it is there.
    for mut rows in story.files.clone() {
        rows.reverse();
        let again = story.preview(&rows).await;
        assert_eq!(again.to_add, 0, "a file adds twice");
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
    for seed in seeds() {
        // A task of its own, so that the seed is told if it fails.
        let lived = tokio::spawn(live(seed)).await;
        assert!(lived.is_ok(), "seed {seed}");
        let one = lived.unwrap();
        all.replaced += one.replaced;
        all.asked += one.asked;
        all.merged += one.merged;
        all.parted += one.parted;
        all.stale += one.stale;
    }
    let seen = [all.replaced, all.asked, all.merged, all.parted, all.stale];
    let each = seen.iter().all(|count| *count > 0);
    assert!(each, "a kind of step never happened: {seen:?}");
}
