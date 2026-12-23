//! Made-up purchases reported by two providers over weeks, each with its own delay, its own
//! dates, holds and ids: at the end each is held once or flagged, and a note is on what it was
//! written on.

use std::collections::{BTreeMap, BTreeSet};

use super::exactly_once::{flagged, note, notes, records};
use super::{World, account, advance, apply, bound_link, record, transactions, window, world};
use coffer_domain::ids::TransactionId;
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_store::TransactionRecord;

/// The sequences tried are spread evenly over the 4,000 that all held when the rules last
/// changed: each part takes every 296th, about fifteen seconds on a busy machine.
const TRIED: u64 = 4_000;
const APART: u64 = 37;
const PARTS: u64 = 8;

const SHOPS: [(&str, i64, i64); 5] = [
    ("METRO TRANSIT FARE", -290, -290),
    ("METRO TRANSIT FARE", -290, -290),
    ("CITY PARKING METER", -500, -500),
    ("BREAKROOM VENDING", -500, -500),
    ("HARBOR TABLE", -5_000, -5_900),
];

/// The same shops in the words of a provider that has its own.
const IN_OTHER_WORDS: [&str; 5] = [
    "CITYLINK PAYGO",
    "CITYLINK PAYGO",
    "CURBSIDE PAY",
    "CANTEEN SNACKS",
    "SQ PIER KITCHEN",
];

/// A text without a word to compare.
const NO_WORDS: &str = "0042 17";

/// Repeatable chance (`SplitMix64`).
struct Chance(u64);

impl Chance {
    /// A number from 0 to `most`.
    fn upto(&mut self, most: i8) -> i8 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        let among = u64::from(most.unsigned_abs()) + 1;
        i8::try_from((mixed ^ (mixed >> 31)) % among).unwrap_or(0)
    }

    fn one_in(&mut self, many: i8) -> bool {
        self.upto(many - 1) == 0
    }
}

#[derive(Debug)]
struct Purchase {
    shop: usize,
    made: i8,
    /// When it posts or, for one given up, goes.
    settled: i8,
    void: bool,
    /// The day someone writes on it, if it is there then.
    noted: Option<i8>,
}

/// Under which id a provider lists a hold's posted form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Posted {
    SameId,
    NewId,
    /// A new id, and the hold it replaces is named.
    NewIdNamingHold,
}

#[derive(Debug)]
struct Provider {
    name: char,
    /// How many days after the fact it knows, and how many later it dates it.
    lag: i8,
    skew: i8,
    holds: bool,
    posted: Posted,
    delta: bool,
    words: Words,
}

/// How a provider words purchases.
#[derive(Debug, Default)]
struct Words {
    /// In its own words, not those of [`SHOPS`].
    own: bool,
    /// The purchases whose pending (`true`) or posted record has no words.
    without: BTreeSet<(usize, bool)>,
}

impl Words {
    fn any(own: bool, purchases: usize, chance: &mut Chance) -> Self {
        let some_without = chance.one_in(3);
        let forms = (0..purchases).flat_map(|number| [(number, true), (number, false)]);
        let without = forms.filter(|_| some_without && chance.one_in(3));
        Self {
            own,
            without: without.collect(),
        }
    }

    fn of(&self, number: usize, shop: usize, pending: bool) -> &'static str {
        if self.without.contains(&(number, pending)) {
            NO_WORDS
        } else if self.own {
            IN_OTHER_WORDS[shop]
        } else {
            SHOPS[shop].0
        }
    }
}

/// How the providers of a sequence differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Differing {
    /// Both word a purchase alike, and date it 2 days apart at most.
    Little,
    /// One may word it differently, or not at all, and date it 4 days after the other.
    More,
}

impl Provider {
    fn any(name: char, chance: &mut Chance) -> Self {
        // Drawn in this order: every saved seed depends on it.
        let lag = chance.upto(2);
        let skew = chance.upto(2);
        let holds = !chance.one_in(3);
        let new_ids = !chance.one_in(3);
        let names_holds = chance.one_in(3);
        let delta = chance.one_in(2);
        let posted = match (new_ids, names_holds) {
            (false, _) => Posted::SameId,
            (true, false) => Posted::NewId,
            (true, true) => Posted::NewIdNamingHold,
        };
        Self {
            name,
            lag,
            skew,
            holds,
            posted,
            delta,
            words: Words::default(),
        }
    }

    /// What it lists at the end of `day`, each with its purchase.
    fn lists(&self, purchases: &[Purchase], day: i8) -> Vec<NormalizedTransaction> {
        let known = day - self.lag;
        let mut listed = Vec::new();
        for (number, one) in purchases.iter().enumerate() {
            let (_, authorized, billed) = SHOPS[one.shop];
            let hold = format!("{}{number}-hold", self.name);
            if one.made <= known && known < one.settled && self.holds {
                let text = self.words.of(number, one.shop, true);
                listed.push(record(&hold, one.made + self.skew, authorized, text, true));
            } else if one.settled <= known && !one.void {
                let id = if self.posted == Posted::SameId {
                    hold.clone()
                } else {
                    format!("{}{number}", self.name)
                };
                let text = self.words.of(number, one.shop, false);
                let mut posted = record(&id, one.settled + self.skew, billed, text, false);
                if self.posted == Posted::NewIdNamingHold && self.holds {
                    posted.replaces_provider_id = Some(hold);
                }
                listed.push(posted);
            }
        }
        listed
    }
}

/// The purchase a record is of, from its id.
fn purchase_of(id: &str) -> usize {
    let digits: String = id.chars().filter(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(usize::MAX)
}

fn purchases_in(one: &TransactionRecord) -> BTreeSet<usize> {
    records(one).into_iter().map(purchase_of).collect()
}

/// Lives one sequence; what is wrong at its end, if anything.
async fn live(seed: u64, differing: Differing) -> Option<String> {
    let mut chance = Chance(seed);
    let count = 2 + i8::try_from(seed % 7).unwrap_or(0);
    let purchases: Vec<Purchase> = (0..count)
        .map(|_| {
            let made = 1 + chance.upto(9);
            Purchase {
                shop: usize::from(chance.upto(4).unsigned_abs()),
                made,
                settled: made + chance.upto(3),
                void: chance.one_in(6),
                noted: chance.one_in(3).then(|| made + chance.upto(4)),
            }
        })
        .collect();
    let mut providers = ['a', 'b'].map(|name| Provider::any(name, &mut chance));
    if differing == Differing::More {
        // A generator of its own, so that a seed still means the same purchases and days.
        let mut chance = Chance(!seed);
        let own = !chance.one_in(4);
        for (provider, own) in providers.iter_mut().zip([false, own]) {
            provider.words = Words::any(own, purchases.len(), &mut chance);
        }
        providers[0].skew = 0;
        providers[1].skew = chance.upto(4);
    }

    let world = world().await;
    let checking = account(&world).await;
    let links = [
        bound_link(&world, &checking).await,
        bound_link(&world, &checking).await,
    ];
    let mut reported = [BTreeSet::new(), BTreeSet::new()];
    let mut noted: BTreeMap<TransactionId, usize> = BTreeMap::new();
    for day in 1..=18 {
        let second_first = chance.one_in(2);
        for turn in [usize::from(second_first), usize::from(!second_first)] {
            // Some days a provider isn't asked; on the last both are.
            if day < 18 && chance.one_in(4) {
                continue;
            }
            let listed = providers[turn].lists(&purchases, day);
            let ids: BTreeSet<String> = listed.iter().map(|one| one.provider_id.clone()).collect();
            let gone: Vec<&str> = reported[turn]
                .difference(&ids)
                .map(String::as_str)
                .collect();
            if providers[turn].delta {
                apply(&world, &links[turn], listed, &gone, Coverage::Delta).await;
            } else {
                apply(&world, &links[turn], listed, &[], window()).await;
            }
            reported[turn] = ids;
            advance(&world);
        }
        let all = transactions(&world, checking.id).await;
        for (number, one) in purchases.iter().enumerate() {
            let its = |held: &&TransactionRecord| purchases_in(held) == BTreeSet::from([number]);
            if one.noted == Some(day)
                && let Some(held) = all.iter().find(its)
                && notes(held).is_none()
            {
                note(&world, held.id, "mine").await;
                noted.insert(held.id, number);
            }
        }
    }
    let all = transactions(&world, checking.id).await;
    let wrong = judge(&world, &purchases, &all, &noted)?;
    Some(format!("{wrong}: {purchases:?} {providers:?}"))
}

/// Every purchase is in one transaction, or in several of which one is flagged. Alike ones may
/// have swapped records: followed from one to the next, they still take one each.
fn judge(
    _: &World,
    purchases: &[Purchase],
    all: &[TransactionRecord],
    noted: &BTreeMap<TransactionId, usize>,
) -> Option<&'static str> {
    let held: Vec<BTreeSet<usize>> = all.iter().map(purchases_in).collect();
    let mut left: BTreeSet<usize> = (0..purchases.len())
        .filter(|n| !purchases[*n].void)
        .collect();
    while let Some(first) = left.pop_first() {
        let mut together = BTreeSet::from([first]);
        let mut places = BTreeSet::new();
        loop {
            let holding = held.iter().enumerate();
            let holding = holding.filter(|(_, held)| !held.is_disjoint(&together));
            let found: BTreeSet<usize> = holding.map(|(place, _)| place).collect();
            if found == places {
                break;
            }
            together.extend(found.iter().flat_map(|place| &held[*place]));
            places = found;
        }
        left.retain(|one| !together.contains(one));
        if places.len() < together.len() {
            return Some("a purchase is lost");
        }
        if places.len() > together.len() && !places.iter().any(|place| flagged(&all[*place])) {
            return Some("a purchase is doubled without a flag");
        }
    }
    for (transaction, number) in noted {
        let Some(place) = all.iter().position(|one| one.id == *transaction) else {
            return Some("a note is lost");
        };
        let alike =
            |other: &usize| SHOPS[purchases[*other].shop].0 == SHOPS[purchases[*number].shop].0;
        if notes(&all[place]).is_none()
            || !(held[place].is_empty() || held[place].iter().any(alike))
        {
            return Some("a note is on another purchase");
        }
    }
    None
}

/// Those that went wrong among the first 800 while only equal words were followed, and 1637,
/// where a transaction was reached by the day it shows but not left by it.
const WRONG_IN_OTHER_WORDS: [u64; 65] = [
    4, 5, 6, 17, 34, 37, 39, 41, 43, 48, 71, 76, 79, 83, 88, 89, 96, 115, 120, 132, 169, 172, 185,
    202, 218, 230, 234, 241, 247, 265, 274, 278, 314, 338, 340, 368, 377, 390, 404, 411, 421, 431,
    434, 441, 454, 516, 530, 537, 539, 559, 570, 578, 589, 598, 608, 643, 662, 688, 707, 755, 760,
    764, 773, 793, 1637,
];

async fn a_part_that_went_wrong_in_other_words_holds(part: usize) {
    let seeds = WRONG_IN_OTHER_WORDS.into_iter().skip(part).step_by(5);
    all_hold(seeds, Differing::More).await;
}

#[tokio::test]
async fn sequences_that_went_wrong_in_other_words_hold_part_1() {
    a_part_that_went_wrong_in_other_words_holds(0).await;
}

#[tokio::test]
async fn sequences_that_went_wrong_in_other_words_hold_part_2() {
    a_part_that_went_wrong_in_other_words_holds(1).await;
}

#[tokio::test]
async fn sequences_that_went_wrong_in_other_words_hold_part_3() {
    a_part_that_went_wrong_in_other_words_holds(2).await;
}

#[tokio::test]
async fn sequences_that_went_wrong_in_other_words_hold_part_4() {
    a_part_that_went_wrong_in_other_words_holds(3).await;
}

#[tokio::test]
async fn sequences_that_went_wrong_in_other_words_hold_part_5() {
    a_part_that_went_wrong_in_other_words_holds(4).await;
}

async fn all_hold(seeds: impl Iterator<Item = u64>, differing: Differing) {
    let mut wrong = Vec::new();
    for seed in seeds {
        if let Some(what) = live(seed, differing).await {
            wrong.push((what.len(), seed, what));
        }
    }
    wrong.sort();
    let smallest = wrong
        .first()
        .map(|(_, seed, what)| format!("sequence {seed}, {what}"));
    assert!(wrong.is_empty(), "{} go wrong, {smallest:?}", wrong.len());
}

async fn a_part_holds(part: u64) {
    let step = usize::try_from(APART * PARTS).unwrap_or(usize::MAX);
    let seeds = (part * APART..TRIED).step_by(step);
    all_hold(seeds, Differing::Little).await;
}

async fn a_part_in_other_words_holds(part: u64) {
    let step = usize::try_from(APART * PARTS).unwrap_or(usize::MAX);
    let seeds = (part * APART..TRIED).step_by(step);
    all_hold(seeds, Differing::More).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_1() {
    a_part_holds(0).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_2() {
    a_part_holds(1).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_3() {
    a_part_holds(2).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_4() {
    a_part_holds(3).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_5() {
    a_part_holds(4).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_6() {
    a_part_holds(5).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_7() {
    a_part_holds(6).await;
}

#[tokio::test]
async fn every_purchase_is_held_once_or_flagged_part_8() {
    a_part_holds(7).await;
}

/// Those that once went wrong, found by trying all 4,000. `regrouping` tells their stories.
#[tokio::test]
async fn sequences_that_went_wrong_hold() {
    let seeds = [662, 685, 805, 853, 1644, 2397, 2676, 3125, 3146];
    all_hold(seeds.into_iter(), Differing::Little).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_1() {
    a_part_in_other_words_holds(0).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_2() {
    a_part_in_other_words_holds(1).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_3() {
    a_part_in_other_words_holds(2).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_4() {
    a_part_in_other_words_holds(3).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_5() {
    a_part_in_other_words_holds(4).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_6() {
    a_part_in_other_words_holds(5).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_7() {
    a_part_in_other_words_holds(6).await;
}

#[tokio::test]
async fn a_purchase_in_other_words_is_held_once_or_flagged_part_8() {
    a_part_in_other_words_holds(7).await;
}
