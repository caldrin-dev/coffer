//! Made-up purchases of two providers, with every question answered as it comes by someone who
//! knows what was bought, who also un-merges what was joined wrongly and now and then merges two
//! by mistake: none is lost, no answer hides a second transaction that would be asked about if
//! answers were forgotten, and a pair is asked about twice only if a record the answer was about
//! has gone or moved (spec §8.4).

use std::collections::{BTreeSet, HashMap};

use super::exactly_once::flagged;
use super::{Link, World, account, advance, apply, bound_link, record, transactions, world};
use coffer_domain::ids::{AccountId, ConnectionId, SourceRecordId, TransactionId};
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_store::TransactionRecord;
use jiff::ToSpan as _;
use jiff::civil::date;

/// The sequences tried, of 600 that all held when this was written: those where an answer once
/// hid a second transaction, and some of each kind. A part takes about 4 seconds in a debug build.
const TRIED: [u64; 24] = [
    0, 34, 41, 88, 90, 142, 181, 1, 2, 3, 100, 137, 200, 242, 300, 333, 350, 402, 419, 455, 500,
    523, 560, 599,
];
const PARTS: usize = 6;

/// The days purchases are made on, and one long after them.
const BUSY: i64 = 22;
const LONG_AFTER: i64 = 150;

/// Repeatable chance (`SplitMix64`).
struct Chance(u64);

impl Chance {
    /// A number from 0 to below `many`.
    fn below(&mut self, many: u64) -> i64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        i64::try_from((mixed ^ (mixed >> 31)) % many).unwrap_or(0)
    }

    fn one_in(&mut self, many: u64) -> bool {
        self.below(many) == 0
    }
}

struct Purchase {
    bill: bool,
    made: i64,
    /// When it posts or, for one given up, goes.
    settled: i64,
    void: bool,
    /// How many days later than others each provider knows it.
    late: [i64; 2],
    /// The second provider never reports it.
    missing: bool,
}

struct Provider {
    name: char,
    /// The place it takes: the first or the second.
    seat: usize,
    lag: i64,
    skew: i64,
    holds: bool,
    new_ids: bool,
    /// A posted purchase names the hold it was, where its id is new.
    names: bool,
    /// It knows nothing older.
    since: i64,
}

impl Provider {
    fn any(name: char, seat: usize, since: i64, chance: &mut Chance, names: bool) -> Self {
        Self {
            name,
            seat,
            lag: chance.below(3),
            skew: chance.below(3),
            holds: !chance.one_in(3),
            new_ids: !chance.one_in(3),
            names,
            since,
        }
    }

    /// What it lists at the end of `day`, and a purchase of another amount that day.
    fn lists(&self, purchases: &[Purchase], day: i64) -> Vec<NormalizedTransaction> {
        let on = |id: String, day: i64, amount, words, pending| NormalizedTransaction {
            posted_on: date(2026, 10, 1) + day.days(),
            ..record(&id, 1, amount, words, pending)
        };
        let mut listed = Vec::new();
        for (number, one) in purchases.iter().enumerate() {
            let known = day - self.lag - one.late[self.seat];
            if one.made < self.since || (one.missing && self.seat == 1) {
                continue;
            }
            let (words, authorized, billed) = if one.bill {
                ("HARBOR TABLE", -5_000, -5_900)
            } else {
                ("METRO TRANSIT FARE", -290, -290)
            };
            let hold = format!("{}{number}-hold", self.name);
            if one.made <= known && known < one.settled && self.holds {
                listed.push(on(hold, one.made + self.skew, authorized, words, true));
            } else if one.settled <= known && !one.void {
                let on_day = one.settled + self.skew;
                let posted = if self.new_ids {
                    let id = format!("{}{number}", self.name);
                    NormalizedTransaction {
                        replaces_provider_id: self.names.then_some(hold),
                        ..on(id, on_day, billed, words, false)
                    }
                } else {
                    on(hold, on_day, billed, words, false)
                };
                listed.push(posted);
            }
        }
        let other = format!("{}-other-{day}", self.name);
        listed.push(on(other, day, -10_000 - day, "BREAKROOM VENDING", false));
        listed
    }
}

/// The purchase a record is of; none for one that only shows a provider goes on.
fn purchase_of(id: &str) -> Option<usize> {
    if id.contains("other") {
        return None;
    }
    let digits: String = id.chars().filter(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn purchases_in(one: &TransactionRecord) -> BTreeSet<usize> {
    let ids = one.sources.iter().map(|source| &source.provider_txn_id);
    ids.filter_map(|id| purchase_of(id)).collect()
}

fn connections_of(one: &TransactionRecord) -> BTreeSet<ConnectionId> {
    one.sources.iter().map(|source| source.connection).collect()
}

fn records_of(one: &TransactionRecord) -> BTreeSet<SourceRecordId> {
    one.sources.iter().map(|source| source.id).collect()
}

/// The transactions that hold `first`'s purchases or, followed from one to the next, those of
/// one that does: alike purchases may have swapped records. And the purchases they hold.
fn together(
    held: &[BTreeSet<usize>],
    first: &BTreeSet<usize>,
) -> (BTreeSet<usize>, BTreeSet<usize>) {
    let mut purchases = first.clone();
    let mut places = BTreeSet::new();
    loop {
        let holding = held.iter().enumerate();
        let holding = holding.filter(|(_, held)| !held.is_disjoint(&purchases));
        let found: BTreeSet<usize> = holding.map(|(place, _)| place).collect();
        if found == places {
            return (places, purchases);
        }
        purchases.extend(found.iter().flat_map(|place| &held[*place]));
        places = found;
    }
}

/// A record in a transaction of fewer than its purchases need, that is the only one there of
/// its purchase: un-merging it is right.
fn joined_wrongly(all: &[TransactionRecord]) -> Option<(TransactionId, SourceRecordId)> {
    let held: Vec<_> = all.iter().map(purchases_in).collect();
    all.iter().zip(&held).find_map(|(one, own)| {
        let (places, purchases) = together(&held, own);
        if own.len() < 2 || places.len() >= purchases.len() {
            return None;
        }
        let alone = one.sources.iter().rev().find(|source| {
            let of = |id: &str| purchase_of(id);
            let same = one.sources.iter();
            let same =
                same.filter(|other| of(&other.provider_txn_id) == of(&source.provider_txn_id));
            of(&source.provider_txn_id).is_some() && same.count() == 1
        })?;
        Some((one.id, alone.id))
    })
}

struct Household {
    world: World,
    account: AccountId,
    /// Whether answers are remembered.
    remembers: bool,
    /// The records of each pair said to be two purchases.
    answered: Vec<[BTreeSet<SourceRecordId>; 2]>,
    /// What the person does unasked.
    whims: Chance,
    outcome: Outcome,
}

impl Household {
    async fn all(&self) -> Vec<TransactionRecord> {
        transactions(&self.world, self.account).await
    }

    /// What a provider lists now, then an answer to each question there is.
    async fn hears(&mut self, link: &Link, listed: Vec<NormalizedTransaction>, gone: &[&str]) {
        let known = |all: &[TransactionRecord]| -> HashMap<String, SourceRecordId> {
            let sources = all.iter().flat_map(|one| one.sources.iter());
            let own = sources.filter(|source| source.connection == link.connection);
            own.map(|source| (source.provider_txn_id.clone(), source.id))
                .collect()
        };
        let named: Vec<_> = listed
            .iter()
            .filter_map(|one| Some((one.replaces_provider_id.clone()?, one.provider_id.clone())))
            .collect();
        let before = known(&self.all().await);
        advance(&self.world);
        apply(&self.world, link, listed, gone, Coverage::Delta).await;
        let after = known(&self.all().await);
        for (hold, posted) in named {
            if let (Some(hold), None, Some(posted)) =
                (before.get(&hold), before.get(&posted), after.get(&posted))
            {
                for side in self.answered.iter_mut().flatten() {
                    if side.remove(hold) {
                        side.insert(*posted);
                    }
                }
            }
        }
        while self.answers_one().await {}
    }

    /// Un-merges one record that was joined wrongly, if there is any.
    async fn unmerges_one(&mut self) -> bool {
        let all = self.all().await;
        let Some((from, source)) = joined_wrongly(&all) else {
            return false;
        };
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        ledger.unmerge(alice, from, source, None).await.unwrap();
        let mut rest = records_of(all.iter().find(|one| one.id == from).unwrap());
        rest.remove(&source);
        self.answered.push([BTreeSet::from([source]), rest]);
        self.outcome.unmerged += 1;
        self.forgets().await;
        while self.answers_one().await {}
        true
    }

    /// Merges two purchases that have nothing in common, if there are any.
    async fn merges_by_mistake(&mut self) {
        let all = self.all().await;
        let bought: Vec<_> = all
            .iter()
            .filter(|one| !purchases_in(one).is_empty())
            .collect();
        let start = usize::try_from(self.whims.below(1_000)).unwrap();
        for step in 0..bought.len() {
            let target = bought[(start + step) % bought.len()];
            let apart = |other: &&&TransactionRecord| {
                connections_of(other).is_disjoint(&connections_of(target))
                    && purchases_in(other).is_disjoint(&purchases_in(target))
            };
            if let Some(duplicate) = bought.iter().find(apart) {
                let (ledger, alice) = (&self.world.ledger, &self.world.alice);
                let merged = ledger.merge(alice, target.id, duplicate.id, true).await;
                merged.unwrap();
                self.outcome.mistakes += 1;
                return;
            }
        }
    }

    async fn forgets(&self) {
        if !self.remembers {
            let mut tx = self.world.server.store.begin().await.unwrap();
            tx.forget_answers(self.account).await.unwrap();
            tx.commit().await.unwrap();
        }
    }

    /// Answers the first question, if any: the two are one when the transactions that hold
    /// their purchases are more than those are.
    async fn answers_one(&mut self) -> bool {
        let all = self.all().await;
        let Some(asked) = all.iter().find(|one| flagged(one)) else {
            return false;
        };
        self.outcome.questions += 1;
        let held: Vec<_> = all.iter().map(purchases_in).collect();
        let (places, purchases) = together(&held, &purchases_in(asked));
        let same = places.iter().map(|place| &all[*place]).find(|other| {
            places.len() > purchases.len()
                && asked.duplicate_candidates.contains(&other.id)
                && connections_of(other).is_disjoint(&connections_of(asked))
        });
        let own = records_of(asked);
        let others = all.iter();
        let others = others.filter(|one| asked.duplicate_candidates.contains(&one.id));
        let pairs: Vec<_> = others
            .map(|other| [own.clone(), records_of(other)])
            .collect();
        let stands = |[first, second]: &[BTreeSet<_>; 2], [one, other]: &[BTreeSet<_>; 2]| {
            (first.is_subset(one) && second.is_subset(other))
                || (first.is_subset(other) && second.is_subset(one))
        };
        let known = |pair| self.answered.iter().any(|answer| stands(answer, pair));
        self.outcome.asked_again |= pairs.iter().any(known);
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        if let Some(same) = same {
            let merged = ledger.merge(alice, asked.id, same.id, true).await;
            merged.unwrap();
            // A question one of them had stays open, though the other was answered about it.
            let all = self.all().await;
            let mut open = Vec::new();
            for one in &all {
                let others = all.iter();
                let others = others.filter(|other| one.duplicate_candidates.contains(&other.id));
                open.extend(others.map(|other| [records_of(one), records_of(other)]));
            }
            self.answered
                .retain(|answer| !open.iter().any(|pair| stands(answer, pair)));
            return true;
        }
        let candidates = &asked.duplicate_candidates;
        let dismissed = ledger.dismiss_duplicate(alice, asked.id, candidates).await;
        dismissed.unwrap();
        self.answered.extend(pairs);
        self.forgets().await;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Happens {
    Nothing,
    /// The second provider is silent for months, while purchases are made and after them.
    Silence,
    /// Another provider takes the second one's place.
    Replaced,
}

fn happens(seed: u64) -> Happens {
    match seed % 3 {
        0 => Happens::Nothing,
        1 => Happens::Silence,
        _ => Happens::Replaced,
    }
}

/// What a sequence came to.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub(super) lost: usize,
    pub(super) doubled: usize,
    pub(super) asked_again: bool,
    pub(super) questions: usize,
    pub(super) unmerged: usize,
    pub(super) mistakes: usize,
}

pub(super) async fn live(seed: u64, remembers: bool) -> Outcome {
    let mut chance = Chance(seed);
    // Apart, so that what is bought and reported doesn't depend on them.
    let mut whims = Chance(!seed);
    let happens = happens(seed);
    let purchases: Vec<Purchase> = (0..4 + chance.below(6))
        .map(|_| {
            let made = chance.below(BUSY.unsigned_abs() - 6);
            Purchase {
                bill: chance.one_in(4),
                made,
                settled: made + chance.below(4),
                void: chance.one_in(4),
                late: [0, 1].map(|_| if chance.one_in(4) { chance.below(8) } else { 0 }),
                missing: chance.one_in(6),
            }
        })
        .collect();
    let turned = 6 + chance.below(10);
    let mut providers = [
        Provider::any('a', 0, 0, &mut chance, whims.one_in(2)),
        Provider::any('b', 1, 0, &mut chance, whims.one_in(2)),
    ];
    let mistaken = whims.one_in(2);
    let world = world().await;
    let checking = account(&world).await;
    let mut links = [
        bound_link(&world, &checking).await,
        bound_link(&world, &checking).await,
    ];
    let mut household = Household {
        world,
        account: checking.id,
        remembers,
        answered: Vec::new(),
        whims,
        outcome: Outcome::default(),
    };
    let mut reported = [BTreeSet::new(), BTreeSet::new()];
    let days = (0..=BUSY + 14).chain([60, 90, 120, LONG_AFTER, LONG_AFTER + 3]);
    for day in days {
        if happens == Happens::Replaced && day == turned {
            let syncs = household.world.server.app_state().sync;
            let removed = syncs.remove_connection(&household.world.alice, links[1].connection);
            removed.await.unwrap();
            while household.answers_one().await {}
            links[1] = bound_link(&household.world, &checking).await;
            let names = household.whims.one_in(2);
            providers[1] = Provider::any('c', 1, turned - 8, &mut chance, names);
            reported[1].clear();
        }
        let second_first = chance.one_in(2);
        for turn in [usize::from(second_first), usize::from(!second_first)] {
            let silent = happens == Happens::Silence && turn == 1;
            if (silent && (turned..LONG_AFTER).contains(&day)) || (day < BUSY && chance.one_in(4)) {
                continue;
            }
            let listed = providers[turn].lists(&purchases, day);
            let ids: BTreeSet<String> = listed.iter().map(|one| one.provider_id.clone()).collect();
            let gone = reported[turn].difference(&ids);
            let gone: Vec<&str> = gone
                .map(String::as_str)
                .filter(|id: &&str| !id.contains("other"))
                .collect();
            household.hears(&links[turn], listed, &gone).await;
            reported[turn] = ids;

            let (notices, slips) = (household.whims.one_in(4), household.whims.one_in(12));
            if notices {
                household.unmerges_one().await;
            }
            if mistaken && slips && day < BUSY {
                household.merges_by_mistake().await;
            }
        }
        // Whatever is still joined wrongly is noticed in the end.
        while (60..LONG_AFTER).contains(&day) && household.unmerges_one().await {}
    }

    let held: Vec<_> = household.all().await.iter().map(purchases_in).collect();
    let made = purchases.iter().enumerate().filter(|(_, one)| !one.void);
    let mut left: BTreeSet<usize> = made.map(|(number, _)| number).collect();
    let mut outcome = household.outcome;
    while let Some(first) = left.pop_first() {
        let (places, there) = together(&held, &BTreeSet::from([first]));
        left.retain(|one| !there.contains(one));
        // One given up is no purchase, though a hold of it may have been taken for another one.
        let real = there.iter().filter(|number| !purchases[**number].void);
        outcome.lost += real.count().saturating_sub(places.len());
        outcome.doubled += places.len().saturating_sub(there.len());
    }
    outcome
}

async fn a_part_holds(part: usize) {
    let mut wrong = Vec::new();
    for seed in TRIED.into_iter().skip(part).step_by(PARTS) {
        let remembered = live(seed, true).await;
        let forgotten = live(seed, false).await;
        if remembered.lost > 0 {
            wrong.push((seed, "a purchase is lost", forgotten.lost > 0));
        }
        if remembered.doubled > forgotten.doubled {
            wrong.push((seed, "an answer hides a second transaction", false));
        }
        if remembered.asked_again {
            wrong.push((seed, "a pair is asked about again", true));
        }
    }
    assert!(
        wrong.is_empty(),
        "sequence, what, and whether it is so without answers: {wrong:?}"
    );
}

#[tokio::test]
async fn truthful_answers_hide_nothing_part_1() {
    a_part_holds(0).await;
}

#[tokio::test]
async fn truthful_answers_hide_nothing_part_2() {
    a_part_holds(1).await;
}

#[tokio::test]
async fn truthful_answers_hide_nothing_part_3() {
    a_part_holds(2).await;
}

#[tokio::test]
async fn truthful_answers_hide_nothing_part_4() {
    a_part_holds(3).await;
}

#[tokio::test]
async fn truthful_answers_hide_nothing_part_5() {
    a_part_holds(4).await;
}

#[tokio::test]
async fn truthful_answers_hide_nothing_part_6() {
    a_part_holds(5).await;
}
