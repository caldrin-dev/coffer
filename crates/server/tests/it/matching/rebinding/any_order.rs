//! Random sequences of fetches, edits, unbindings and bindings of two providers: whatever
//! their order, each purchase is there once or asked about, with everything entered on it.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::CategoryId;
use coffer_domain::transactions::ReviewStatus;
use coffer_server::ledger::transactions::TransactionPatch;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::{AccountRecord, TransactionRecord};

use super::super::exactly_once::{flagged, note, notes, records, replacing};
use super::super::{categorize, category, record};
use super::{Fed, details, fed};
use control::{Step, Story, count, never_unbound};

mod control;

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
}

const SHOPS: [(&str, i64); 4] = [
    ("METRO TRANSIT FARE", -290),
    ("METRO TRANSIT FARE", -290),
    ("CITY PARKING METER", -500),
    ("1234 56", -700),
];

#[derive(Debug)]
struct Purchase {
    shop: usize,
    day: i8,
    /// Whether each provider reports it, and holds it first.
    reported: [bool; 2],
    held: [bool; 2],
}

/// What a provider lists: holds first, then their posted forms, which name them.
fn listed(provider: usize, purchases: &[Purchase], settled: bool) -> Vec<NormalizedTransaction> {
    let name = ["a", "b"][provider];
    let its = purchases.iter().enumerate();
    its.filter(|(_, one)| one.reported[provider])
        .map(|(number, one)| {
            let (words, amount) = SHOPS[one.shop];
            let day = one.day + i8::try_from(provider).unwrap();
            let hold = format!("{name}{number}-hold");
            if one.held[provider] && !settled {
                return record(&hold, day, amount, words, true);
            }
            let posted = record(&format!("{name}{number}"), day, amount, words, false);
            if one.held[provider] {
                replacing(posted, &hold)
            } else {
                posted
            }
        })
        .collect()
}

fn purchases_in(one: &TransactionRecord) -> BTreeSet<usize> {
    let digits = |id: &str| id.chars().filter(char::is_ascii_digit).collect::<String>();
    let ids = records(one).into_iter();
    ids.map(|id| digits(id).parse().unwrap()).collect()
}

/// The records, whatever their form: a hold and what it posted as are one.
fn purchases_named<'r>(records: impl IntoIterator<Item = &'r str>) -> BTreeSet<String> {
    let records = records.into_iter();
    records
        .map(|id| id.trim_end_matches("-hold").to_owned())
        .collect()
}

/// A note, and what else was entered with it.
struct Entry {
    /// The records its transaction held when it was written, or last held. After an un-merge,
    /// those that stayed with it.
    on: BTreeSet<String>,
    split: Option<(CategoryId, i64)>,
}

impl Entry {
    /// Whether `one`, which has its note, has the rest and a record it was written on.
    fn is_whole_on(&self, one: &TransactionRecord) -> Result<(), &'static str> {
        if one.review != ReviewStatus::Reviewed {
            return Err("a review is lost");
        }
        let splits = one.splits.iter();
        let splits = splits.map(|split| (split.category, split.minor_units));
        if splits.collect::<Vec<_>>() != Vec::from_iter(self.split) {
            return Err("a category or a split is lost");
        }
        if purchases_named(records(one)).is_disjoint(&self.on) {
            return Err("a note is on another purchase than the one it was written on");
        }
        Ok(())
    }
}

/// What a person did in a sequence, and all that happened in it.
#[derive(Default)]
struct Entered {
    notes: BTreeMap<String, Entry>,
    apart: BTreeSet<usize>,
    story: Story,
}

/// Edits, un-merges and merges, at random.
async fn touch(fed: &Fed, chance: &mut Chance, entered: &mut Entered) {
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    let food = category(&fed.world, &format!("Food {}", entered.notes.len())).await;
    let all = fed.all().await;
    entered.story.saw(&all);
    for one in all {
        let mut written = notes(&one).map(str::to_owned);
        if one.notes.is_none() && chance.one_in(3) {
            let text = format!("note {}", entered.notes.len());
            note(&fed.world, one.id, &text).await;
            let split = chance.one_in(2);
            if split {
                categorize(&fed.world, one.id, &[(food, one.amount_minor)]).await;
            }
            let on = entered.story.held_by(one.id);
            let entry = Entry {
                on: purchases_named(on.iter().map(String::as_str)),
                split: split.then_some((food, one.amount_minor)),
            };
            entered.story.steps.push(Step::Noted {
                on,
                text: text.clone(),
                split,
            });
            let reviewed = TransactionPatch {
                review: Some(ReviewStatus::Reviewed),
                ..TransactionPatch::default()
            };
            ledger
                .update_transaction(alice, one.id, reviewed)
                .await
                .unwrap();
            entered.notes.insert(text.clone(), entry);
            written = Some(text);
        }
        if one.sources.len() > 1 && chance.one_in(4) {
            let split_off = one.sources[0].id;
            let done = ledger.unmerge(alice, one.id, split_off, None).await;
            done.unwrap();
            if let Some(entry) = written.and_then(|text| entered.notes.get_mut(&text)) {
                let stayed = one.sources[1..].iter();
                entry.on = purchases_named(stayed.map(|source| source.provider_txn_id.as_str()));
            }
            entered.apart.extend(purchases_in(&one));
            entered.story.steps.push(Step::Unmerged {
                from: entered.story.held_by(one.id),
                record: one.sources[0].provider_txn_id.clone(),
            });
        }
    }
    let all = fed.all().await;
    entered.story.saw(&all);
    for one in all {
        let Some(other) = one.duplicate_candidates.first() else {
            continue;
        };
        let all = fed.all().await;
        let asked_about = all.iter().find(|row| row.id == *other);
        let one_purchase = asked_about.is_some_and(|row| purchases_in(row) == purchases_in(&one));
        // Merging two purchases would lose one, and that is not the binding's doing.
        if chance.one_in(2) && one_purchase {
            // Refused where the other has notes of its own, or they are distinct.
            let done = ledger.merge(alice, one.id, *other, false).await;
            if done.is_ok() {
                entered.story.steps.push(Step::Merged {
                    one: entered.story.held_by(one.id),
                    other: entered.story.held_by(*other),
                });
            }
        }
    }
}

/// Whether every transaction of `before` that is still there says what it said.
fn as_if_never_unbound(before: &[TransactionRecord], after: &[TransactionRecord]) -> bool {
    let now: BTreeMap<_, _> = after.iter().map(|one| (one.id, one)).collect();
    // The record of a deleted transaction is matched as on a first binding, so it may join
    // one that stayed, which then shows more than it did, and all a person entered.
    let gone = before.iter().filter(|one| !now.contains_key(&one.id));
    let placed_again: BTreeSet<&str> = gone.flat_map(records).collect();
    let mut kept = before
        .iter()
        .filter_map(|one| Some((one, *now.get(&one.id)?)));
    kept.all(|(was, is)| {
        let had: BTreeSet<&str> = records(was).into_iter().collect();
        let has: BTreeSet<&str> = records(is).into_iter().collect();
        if had == has {
            return details(was) == details(is);
        }
        let entered = |one: &TransactionRecord| {
            let splits = one.splits.iter();
            let splits = splits.map(|split| (split.category, split.minor_units));
            let splits: Vec<_> = splits.collect();
            (one.account, one.notes.clone(), one.review, splits)
        };
        had.is_subset(&has)
            && has.difference(&had).all(|one| placed_again.contains(one))
            && entered(was) == entered(is)
    })
}

/// One random sequence.
struct Sequence {
    chance: Chance,
    fed: Fed,
    purchases: Vec<Purchase>,
    /// Whether each provider has posted its holds.
    settled: [bool; 2],
    entered: Entered,
}

impl Sequence {
    async fn begin(seed: u64) -> Self {
        let mut chance = Chance(seed);
        let purchases = (0..2 + chance.below(5))
            .map(|_| Purchase {
                shop: chance.below(SHOPS.len()),
                day: 1 + i8::try_from(chance.below(9)).unwrap(),
                reported: [!chance.one_in(4), !chance.one_in(4)],
                held: [chance.one_in(3), chance.one_in(3)],
            })
            .collect();
        Self {
            chance,
            fed: fed().await,
            purchases,
            settled: [false; 2],
            entered: Entered::default(),
        }
    }

    async fn unbind(&mut self, provider: usize) {
        self.entered.story.saw(&self.fed.all().await);
        self.fed.unbind(provider).await;
        self.entered.story.steps.push(Step::Unbound(provider));
    }

    async fn bind(&mut self, provider: usize, to: &AccountRecord) -> Result<(), String> {
        let bound = self.fed.try_bind(provider, to).await;
        bound.unwrap();
        self.entered
            .story
            .steps
            .push(if to.id == self.fed.right.id {
                Step::BoundToRight(provider)
            } else {
                Step::BoundToWrong(provider)
            });
        if self.fed.has_one_nothing_removes().await {
            return Err(self.told("a transaction has no record and no flag"));
        }
        Ok(())
    }

    async fn tell(&mut self, provider: usize, settled: bool) {
        let held = listed(provider, &self.purchases, false).into_iter();
        let gone = held.filter(|one| one.pending && settled && !self.settled[provider]);
        let gone: Vec<String> = gone.map(|one| one.provider_id).collect();
        let ids: Vec<&str> = gone.iter().map(String::as_str).collect();
        let listed = listed(provider, &self.purchases, settled);
        self.fed.tell(provider, listed, &ids).await;
        self.settled[provider] |= settled;
        self.entered.story.steps.push(Step::Told {
            provider,
            settled,
            gone,
        });
    }

    async fn touch(&mut self) {
        touch(&self.fed, &mut self.chance, &mut self.entered).await;
    }

    /// Unbinds `provider`, and may bind it again, there or elsewhere. At the end, it is
    /// bound to the right account.
    async fn rebind(&mut self, provider: usize, last: bool) -> Result<(), String> {
        let (wrong, right) = (self.fed.wrong.clone(), self.fed.right.clone());
        let bound = self.fed.links[provider].account.clone();
        if let Some(bound) = &bound
            && (!last || bound.id != right.id)
        {
            let before = self.fed.all().await;
            self.unbind(provider).await;
            if !last && self.chance.one_in(2) {
                self.bind(provider, bound).await?;
                if !as_if_never_unbound(&before, &self.fed.all().await) {
                    return Err(self.told("not as if it had never been unbound"));
                }
            }
        }
        if self.fed.links[provider].account.is_none() && (last || self.chance.one_in(2)) {
            let to = if last || self.chance.one_in(2) {
                &right
            } else {
                &wrong
            };
            self.bind(provider, to).await?;
        }
        Ok(())
    }

    /// `what` went wrong, and all that happened before.
    fn told(&self, what: &str) -> String {
        let purchases = &self.purchases;
        let steps = &self.entered.story.steps;
        format!("{what}\n{purchases:#?}\n{steps:#?}")
    }

    /// Whether everything entered is still there, on the purchase it was entered on, and
    /// nothing is left where it was wrong.
    async fn kept_everything(&self) -> Result<(), &'static str> {
        let all = self.fed.all().await;
        for (text, entry) in &self.entered.notes {
            let noted = all.iter().find(|one| notes(one) == Some(text));
            entry.is_whole_on(noted.ok_or("a note is lost")?)?;
        }
        let wrong = self.fed.wrong.id;
        let mut left = all.iter().filter(|one| one.account == wrong);
        if left.any(|one| !one.sources.is_empty()) {
            return Err("a record is left in the wrong account");
        }
        Ok(())
    }

    /// Whether it shows every purchase its control does, and doubles none its control
    /// doesn't.
    async fn compared(&self) -> Result<(), String> {
        let reported = self.purchases.iter().enumerate();
        let reported = reported.filter(|(_, one)| one.reported.contains(&true));
        let reported = reported.map(|(number, _)| number).collect();
        let here = self.fed.of(&self.fed.right).await;
        let own = count(&here, &reported, &self.entered.apart);
        let steps = &self.entered.story.steps;
        let (there, apart) = never_unbound(&self.purchases, steps).await;
        let control = count(&there, &reported, &apart);
        if own.lost <= control.lost && own.doubled <= control.doubled {
            return Ok(());
        }
        let shown = |all: &[TransactionRecord]| {
            let all = all.iter().map(|one| (records(one), flagged(one)));
            format!("{:?}", all.collect::<Vec<_>>())
        };
        let what = format!(
            "{own:?}, control {control:?}\nhere {}\ncontrol {}",
            shown(&here),
            shown(&there)
        );
        Err(self.told(&what))
    }
}

/// Lives one sequence; what is wrong in it, if anything.
async fn live(seed: u64) -> Result<(), String> {
    let mut sequence = Sequence::begin(seed).await;
    let right = sequence.fed.right.clone();
    for provider in [0, 1] {
        if sequence.chance.one_in(3) {
            sequence.unbind(provider).await;
            sequence.bind(provider, &right).await?;
        }
        sequence.tell(provider, false).await;
    }
    sequence.touch().await;
    let steps = 3 + sequence.chance.below(5);
    for step in 0..steps + 2 {
        let last = step >= steps;
        let provider = if last {
            step - steps
        } else {
            sequence.chance.below(2)
        };
        sequence.rebind(provider, last).await?;
        if last || sequence.chance.one_in(3) {
            let turn = if last {
                provider
            } else {
                sequence.chance.below(2)
            };
            sequence.tell(turn, true).await;
        }
        if !last && sequence.chance.one_in(3) {
            sequence.touch().await;
        }
    }
    let kept = sequence.kept_everything().await;
    kept.map_err(|what| sequence.told(what))?;
    sequence.compared().await
}

/// `COFFER_SEQUENCES` names the seeds to live, for a change of the rules: `all` of the 300, or
/// some, separated by commas. Without it, one in 50 and those that once went wrong.
const TRIED: u64 = 300;
/// Enough that each part of `all` stays within a test's time limit on a loaded machine.
const PARTS: usize = 10;
const WENT_WRONG: [u64; 18] = [
    26, 34, 61, 65, 71, 89, 90, 124, 154, 156, 168, 185, 194, 215, 222, 239, 268, 273,
];

fn seeds() -> BTreeSet<u64> {
    match std::env::var("COFFER_SEQUENCES").as_deref() {
        Ok("all") => (0..TRIED).collect(),
        Ok(some) => some.split(',').map(|seed| seed.parse().unwrap()).collect(),
        Err(_) => (0..TRIED)
            .step_by(50)
            .chain([240])
            .chain(WENT_WRONG)
            .collect(),
    }
}

async fn a_part_holds(part: usize) {
    let mut wrong = Vec::new();
    for seed in seeds().into_iter().skip(part).step_by(PARTS) {
        if let Err(what) = live(seed).await {
            wrong.push(format!("seed {seed}: {what}"));
        }
    }
    let all = wrong.join("\n\n");
    assert!(wrong.is_empty(), "{} go wrong:\n{all}", wrong.len());
}

/// One test for each part, so that they run side by side.
macro_rules! parts {
    ($($name:ident = $part:literal),+ $(,)?) => {$(
        #[tokio::test]
        async fn $name() {
            a_part_holds($part).await;
        }
    )+};
}

parts! {
    any_order_of_binding_keeps_everything_part_1 = 0,
    any_order_of_binding_keeps_everything_part_2 = 1,
    any_order_of_binding_keeps_everything_part_3 = 2,
    any_order_of_binding_keeps_everything_part_4 = 3,
    any_order_of_binding_keeps_everything_part_5 = 4,
    any_order_of_binding_keeps_everything_part_6 = 5,
    any_order_of_binding_keeps_everything_part_7 = 6,
    any_order_of_binding_keeps_everything_part_8 = 7,
    any_order_of_binding_keeps_everything_part_9 = 8,
    any_order_of_binding_keeps_everything_part_10 = 9,
}
