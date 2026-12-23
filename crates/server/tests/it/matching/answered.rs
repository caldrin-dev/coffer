//! Made-up purchases of two providers, with every question answered as it comes by someone who
//! knows what was bought: none is lost, no answer hides a second transaction that would be
//! asked about if answers were forgotten, and none is asked for twice unless its provider took
//! a record back (spec §8.4).

use std::collections::{BTreeMap, BTreeSet};

use super::exactly_once::flagged;
use super::{Link, World, account, advance, apply, bound_link, record, transactions, world};
use coffer_domain::ids::{AccountId, ConnectionId, TransactionId};
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_store::TransactionRecord;
use jiff::ToSpan as _;
use jiff::civil::date;

/// The sequences tried are spread evenly over the 300 that all held when this was written:
/// each part takes every 76th, 3 to 4 seconds in a debug build at a load of about 9.
const TRIED: u64 = 300;
const APART: usize = 76;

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
    /// It knows nothing older.
    since: i64,
}

impl Provider {
    fn any(name: char, seat: usize, since: i64, chance: &mut Chance) -> Self {
        Self {
            name,
            seat,
            lag: chance.below(3),
            skew: chance.below(3),
            holds: !chance.one_in(3),
            new_ids: !chance.one_in(3),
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
                let id = if self.new_ids {
                    format!("{}{number}", self.name)
                } else {
                    hold
                };
                listed.push(on(id, one.settled + self.skew, billed, words, false));
            }
        }
        let other = format!("{}-other-{day}", self.name);
        listed.push(on(other, day, -10_000 - day, "BREAKROOM VENDING", false));
        listed
    }
}

/// The purchases `one` holds records of; none for one that only shows a provider goes on.
fn purchases_in(one: &TransactionRecord) -> BTreeSet<usize> {
    let ids = one.sources.iter().map(|source| &source.provider_txn_id);
    ids.filter(|id| !id.contains("other"))
        .filter_map(|id| {
            let digits: String = id.chars().filter(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

fn connections_of(one: &TransactionRecord) -> BTreeSet<ConnectionId> {
    one.sources.iter().map(|source| source.connection).collect()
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

struct Household {
    world: World,
    account: AccountId,
    /// Whether answers are remembered.
    remembers: bool,
    /// The pairs said to be two purchases, until a record of one is taken back.
    answered: BTreeSet<(TransactionId, TransactionId)>,
    asked_again: bool,
}

impl Household {
    /// What a provider lists now, then an answer to each question there is.
    async fn hears(&mut self, link: &Link, listed: Vec<NormalizedTransaction>, gone: &[&str]) {
        let before = transactions(&self.world, self.account).await;
        advance(&self.world);
        apply(&self.world, link, listed, gone, Coverage::Delta).await;
        let after = transactions(&self.world, self.account).await;
        let after: BTreeMap<_, _> = after
            .iter()
            .map(|one| (one.id, connections_of(one)))
            .collect();
        for one in &before {
            let kept = after.get(&one.id);
            if kept.is_none_or(|kept| !connections_of(one).is_subset(kept)) {
                let id = one.id;
                self.answered.retain(|pair| pair.0 != id && pair.1 != id);
            }
        }
        while self.answers_one().await {}
    }

    /// Answers the first question, if any: the two are one when the transactions that hold
    /// their purchases are more than those are.
    async fn answers_one(&mut self) -> bool {
        let all = transactions(&self.world, self.account).await;
        let Some(asked) = all.iter().find(|one| flagged(one)) else {
            return false;
        };
        let held: Vec<_> = all.iter().map(purchases_in).collect();
        let (places, purchases) = together(&held, &purchases_in(asked));
        let same = places.iter().map(|place| &all[*place]).find(|other| {
            places.len() > purchases.len()
                && asked.duplicate_candidates.contains(&other.id)
                && connections_of(other).is_disjoint(&connections_of(asked))
        });
        let pairs = asked.duplicate_candidates.iter();
        let pairs = pairs.map(|other| (asked.id.min(*other), asked.id.max(*other)));
        let pairs: Vec<_> = pairs.collect();
        self.asked_again |= pairs.iter().any(|pair| self.answered.contains(pair));
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        if let Some(same) = same {
            let merged = ledger.merge(alice, asked.id, same.id, true).await;
            merged.unwrap();
            return true;
        }
        ledger.dismiss_duplicate(alice, asked.id).await.unwrap();
        self.answered.extend(pairs);
        if !self.remembers {
            let mut tx = self.world.server.store.begin().await.unwrap();
            tx.lapse_answers(asked.id).await.unwrap();
            tx.commit().await.unwrap();
        }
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

/// What is wrong at the end of a sequence.
struct Outcome {
    lost: usize,
    doubled: usize,
    asked_again: bool,
}

async fn live(seed: u64, remembers: bool) -> Outcome {
    let mut chance = Chance(seed);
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
        Provider::any('a', 0, 0, &mut chance),
        Provider::any('b', 1, 0, &mut chance),
    ];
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
        answered: BTreeSet::new(),
        asked_again: false,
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
            providers[1] = Provider::any('c', 1, turned - 8, &mut chance);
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
        }
    }

    let all = transactions(&household.world, household.account).await;
    let held: Vec<_> = all.iter().map(purchases_in).collect();
    let made = purchases.iter().enumerate().filter(|(_, one)| !one.void);
    let mut left: BTreeSet<usize> = made.map(|(number, _)| number).collect();
    let (mut lost, mut doubled) = (0, 0);
    while let Some(first) = left.pop_first() {
        let (places, purchases) = together(&held, &BTreeSet::from([first]));
        left.retain(|one| !purchases.contains(one));
        lost += purchases.len().saturating_sub(places.len());
        doubled += places.len().saturating_sub(purchases.len());
    }
    Outcome {
        lost,
        doubled,
        asked_again: household.asked_again,
    }
}

async fn a_part_holds(part: u64) {
    all_hold((part..TRIED).step_by(APART)).await;
}

/// Where a hold given up once left an answer that hid a second transaction.
#[tokio::test]
async fn a_sequence_that_went_wrong_holds() {
    all_hold([142].into_iter()).await;
}

async fn all_hold(seeds: impl Iterator<Item = u64>) {
    let mut wrong = Vec::new();
    for seed in seeds {
        let remembered = live(seed, true).await;
        let forgotten = live(seed, false).await;
        // Where a provider replaces another, a purchase only the first reported may join one
        // only the second did, whatever is answered (a known limit of spec §8.4).
        let known = if happens(seed) == Happens::Replaced {
            forgotten.lost
        } else {
            0
        };
        if remembered.lost > known {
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
