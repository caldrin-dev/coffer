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
    ChangedLines, ImportError, ImportRequest, Pick, Preview, Target,
};
use coffer_store::TransactionRecord;
use jiff::civil::date;

use super::guards::{account, bank_account, conflict};
use super::{LAYOUT, World, counts, file, new_card, world};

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
    (
        one.transacted_on.unwrap().to_string(),
        one.posted_on.to_string(),
        one.amount_minor,
        one.raw_description.as_str().to_owned(),
        one.buyer
            .as_ref()
            .map_or(String::new(), |one| one.as_str().to_owned()),
    )
}

fn shown(one: &coffer_server::sync::statements::Shown) -> Says {
    (
        one.made_on.unwrap().to_string(),
        one.cleared_on.to_string(),
        one.amount_minor,
        one.description.clone(),
        one.buyer.clone().unwrap_or_default(),
    )
}

fn records(one: &TransactionRecord) -> BTreeSet<String> {
    let sources = one.sources.iter();
    sources.map(|one| one.provider_txn_id.clone()).collect()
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
    /// The purchases a person merged or parted, and how many of them were found asked about.
    touched: BTreeSet<TransactionId>,
    asked: usize,
    replaced: usize,
    merged: usize,
    parted: usize,
    stale: usize,
}

impl Story<'_> {
    async fn all(&self) -> BTreeMap<TransactionId, TransactionRecord> {
        let all = self.world.purchases(self.card).await.into_iter();
        all.map(|one| (one.id, one)).collect()
    }

    async fn preview(&self, rows: &[String]) -> Preview {
        let rows: Vec<_> = rows.iter().map(String::as_str).collect();
        let into = Target::Account(self.card);
        let preview = self.world.preview(&file(&rows), Some(&into)).await;
        preview.unwrap()
    }

    /// Whether `preview` leaves a person's work to chance: a purchase it pairs, and one it says
    /// nothing of that looks the same, or that looks the same but for the right buyer.
    fn left_to_chance(
        preview: &Preview,
        before: &BTreeMap<TransactionId, TransactionRecord>,
        there: &BTreeSet<TransactionId>,
    ) -> bool {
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

    /// Imports `rows` as `preview` showed it, and compares what changed with what it said.
    async fn import(
        &mut self,
        chance: &mut Chance,
        rows: &[String],
        preview: &Preview,
    ) -> Result<(), &'static str> {
        let before = self.all().await;
        let mut picks = Vec::new();
        let mut pairs: Vec<(TransactionId, Says)> = Vec::new();
        let replace = chance.one_in(2);
        if let Some(changed) = &preview.changed {
            assert!(changed.first.len() == usize::try_from(changed.count).unwrap());
            pairs.extend(
                changed
                    .first
                    .iter()
                    .map(|one| (one.purchase, shown(&one.new))),
            );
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
        if !replace {
            picks.clear();
            pairs.clear();
        }
        let choice = if replace {
            ChangedLines::Replace
        } else {
            ChangedLines::KeepBoth
        };
        let rows_text: Vec<_> = rows.iter().map(String::as_str).collect();
        let text = file(&rows_text);
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: &preview.plan,
            content: text.as_bytes(),
            changed: Some(choice),
            picks: &picks,
            into: Target::Account(self.card),
        };
        let done = match self
            .world
            .imports
            .import(&self.world.alice, &LAYOUT, &request)
            .await
        {
            Ok(done) => done,
            Err(ImportError::PlanChanged) => return Err("the plan changed"),
            Err(_) => panic!("an import was refused"),
        };
        let after = self.all().await;
        let mut listed: BTreeMap<&String, usize> = BTreeMap::new();
        for row in rows {
            *listed.entry(row).or_default() += 1;
        }
        for (row, count) in listed {
            let most = self.most.entry(row.clone()).or_default();
            *most = count.max(*most);
        }
        self.files.push(rows.to_vec());
        if done.known {
            assert!(after == before, "a known file changed something");
            return Ok(());
        }
        let [new, replaced, there, _] = counts(&done);
        assert!(
            replaced == u32::try_from(pairs.len()).unwrap(),
            "another count replaced"
        );
        assert!(there == preview.already_there, "another count was there");
        assert!(after.len() == before.len() + usize::try_from(new).unwrap());
        let pairs: BTreeMap<_, _> = pairs.into_iter().collect();
        for (id, old) in &before {
            let now = &after[id];
            match pairs.get(id) {
                Some(line) => assert!(says(now) == *line, "it shows another line"),
                None => assert!(now == old, "a purchase nobody named changed"),
            }
        }
        self.asked += picks.len();
        self.replaced += pairs.len();
        Ok(())
    }

    async fn write(&mut self, chance: &mut Chance) {
        let all: Vec<_> = self.all().await.into_values().collect();
        if all.is_empty() {
            return;
        }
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
        ledger
            .update_transaction(alice, one.id, patch)
            .await
            .unwrap();
    }

    async fn merge(&mut self, chance: &mut Chance) {
        let all: Vec<_> = self.all().await.into_values().collect();
        if all.len() < 2 {
            return;
        }
        let one = &all[chance.below(all.len())];
        let other = &all[chance.below(all.len())];
        let ledger = &self.world.server.ledger;
        let merged = ledger
            .merge(&self.world.alice, one.id, other.id, false)
            .await;
        let after = self.all().await;
        if merged.is_ok() {
            self.merged += 1;
            self.touched.insert(one.id);
            assert!(!other.is_someones(), "work was merged away");
            assert!(after.len() + 1 == all.len());
            let mut both = records(one);
            both.extend(records(other));
            assert!(records(&after[&one.id]) == both, "a merge lost a record");
        } else {
            assert!(after.len() == all.len());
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
        self.parted += 1;
        if let Some(text) = &one.notes {
            let on = self.notes.get_mut(text.as_str()).unwrap();
            on.remove(&record.provider_txn_id);
            if on.is_empty() {
                // It was written on that one alone, and stays with what was merged with it since.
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
        let refused = world
            .preview(&text, Some(&Target::Account(self.card)))
            .await;
        assert_eq!(conflict(refused), "the account is closed");
        let new = world.preview(&text, None).await.unwrap();
        assert!(new.account.is_none());
        let held = rows.iter().filter(|row| self.most.contains_key(**row));
        assert_eq!(
            new.elsewhere.is_empty(),
            held.count() == 0,
            "lines of another card"
        );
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
        assert!(held.len() == distinct.len(), "a record twice");
        assert!(
            held.len() == self.most.values().sum::<usize>(),
            "a line lost or twice"
        );
        for (note, on) in &self.notes {
            let mut its = all.values();
            let its = its.find(|one| one.notes.as_ref().is_some_and(|text| text.as_str() == note));
            let its = its.expect("a note is lost");
            assert!(
                !records(its).is_disjoint(on),
                "a note is on another purchase"
            );
        }
        let store = &self.world.server.store;
        let feed = self.world.feed(self.card).await.id;
        let mut tx = store.begin_read().await.unwrap();
        let days = (date(2026, 11, 1), date(2026, 12, 31));
        let read = tx.statement_purchases(self.card, feed, days).await.unwrap();
        assert!(read.len() == all.len());
        for one in read {
            let record = &all[&one.transaction];
            assert_eq!(one.someones, record.is_someones(), "whose work it is");
            let shown = record.sources.iter().find(|source| source.id == one.shown);
            let shown = &shown.unwrap().fields;
            assert!(shown.buyer == record.buyer && shown.amount_minor == record.amount_minor);
            if !self.touched.contains(&one.transaction) {
                let merged = tx.merged_from_statements(one.transaction).await.unwrap();
                assert!(!merged, "a merge nobody made");
            }
        }
    }

    async fn step(&mut self, chance: &mut Chance) {
        match chance.below(12) {
            0..=4 => {
                let rows = chance.rows(&self.files);
                let preview = self.preview(&rows).await;
                let before = self.all().await;
                let there = self.listed(&rows, &before);
                assert!(
                    !Self::left_to_chance(&preview, &before, &there),
                    "left to chance"
                );
                let mut late = false;
                if chance.one_in(3) {
                    late = true;
                    match chance.below(4) {
                        0 => self.write(chance).await,
                        1 => self.merge(chance).await,
                        2 => self.part(chance).await,
                        _ => {
                            let others = chance.rows(&self.files);
                            let shown = self.preview(&others).await;
                            self.import(chance, &others, &shown).await.unwrap();
                        }
                    }
                }
                let done = self.import(chance, &rows, &preview).await;
                assert!(late || done.is_ok(), "nothing happened since the preview");
                self.stale += usize::from(done.is_err());
            }
            5 | 6 => self.write(chance).await,
            7 | 8 => self.merge(chance).await,
            9 => self.part(chance).await,
            10 => self.close(chance).await,
            _ => {
                let bound = self
                    .world
                    .server
                    .sync
                    .bind(&self.world.alice, self.bank, self.card);
                assert!(matches!(bound.await, Err(SyncError::Conflict(_))));
            }
        }
    }

    /// The purchases that hold a line of `rows`, as far as the file lists so many.
    fn listed(
        &self,
        rows: &[String],
        all: &BTreeMap<TransactionId, TransactionRecord>,
    ) -> BTreeSet<TransactionId> {
        // A purchase with any record like a line of the file may be listed: leaving such out of
        // the question only asks less.
        let lines: BTreeSet<Says> = rows
            .iter()
            .map(|row| {
                let cells: Vec<_> = row.split(',').collect();
                let minor: i64 = cells[5].replace('.', "").parse().unwrap();
                let [made, cleared, wording] = [0, 1, 2].map(|at: usize| cells[at].to_owned());
                (made, cleared, -minor, wording, cells[6].to_owned())
            })
            .collect();
        let holds = |one: &&TransactionRecord| {
            one.sources.iter().any(|source| {
                let fields = &source.fields;
                let buyer = fields.buyer.as_ref().map_or("", |one| one.as_str());
                lines.contains(&(
                    fields.transacted_on.unwrap().to_string(),
                    fields.posted_on.to_string(),
                    fields.amount_minor,
                    fields.description.as_str().to_owned(),
                    buyer.to_owned(),
                ))
            })
        };
        all.values().filter(holds).map(|one| one.id).collect()
    }
}

/// Runs one sequence, and says how often it replaced, asked, merged, parted and was refused.
async fn live(seed: u64) -> [usize; 5] {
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
        files: vec![first],
        most,
        notes: BTreeMap::new(),
        touched: BTreeSet::new(),
        asked: 0,
        replaced: 0,
        merged: 0,
        parted: 0,
        stale: 0,
    };
    for _ in 0..STEPS {
        story.step(&mut chance).await;
        story.check().await;
    }
    // Every file again, in another order: all of it is there.
    for mut rows in story.files.clone() {
        rows.reverse();
        let again = story.preview(&rows).await;
        assert!(
            again.to_add == 0 && again.changed.is_none(),
            "a file adds twice"
        );
    }

    // A card that the bank feeds takes none of them.
    let fed = account(&world, "USD").await;
    let bound = world.server.sync.bind(&world.alice, story.bank, fed).await;
    bound.unwrap();
    let (text, into) = (file(&[super::STORE]), Target::Account(fed));
    let refused = world.preview(&text, Some(&into)).await;
    assert_eq!(conflict(refused), super::guards::BANK_FEEDS);
    [
        story.replaced,
        story.asked,
        story.merged,
        story.parted,
        story.stale,
    ]
}

fn seeds() -> std::ops::Range<u64> {
    let asked = std::env::var("STATEMENT_SEEDS").ok();
    let asked = asked.as_deref().and_then(|asked| {
        let (first, last) = asked.split_once("..")?;
        Some(first.parse().ok()?..last.parse().ok()?)
    });
    asked.unwrap_or(0..40)
}

#[tokio::test]
async fn whatever_the_order_each_purchase_lands_once_with_its_notes() {
    let mut seen = [0; 5];
    for seed in seeds() {
        // Shown only if it fails.
        eprintln!("seed {seed}");
        for (sum, one) in seen.iter_mut().zip(live(seed).await) {
            *sum += one;
        }
    }
    eprintln!("replaced, asked, merged, parted, refused as stale: {seen:?}");
    assert!(
        seen.iter().all(|count| *count > 0),
        "a kind of step never happened"
    );
}
