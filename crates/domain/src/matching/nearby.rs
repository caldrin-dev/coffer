//! What lies near a record: a purchase's day, amount and words, and an index
//! that finds the nearest that could be the same one without listing them all.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Bound;

use jiff::civil::{Date, date};

use super::{Candidate, DATE_TOLERANCE_DAYS, Incoming, within_successor_tolerance};

/// What one purchase is compared with another by.
#[derive(Debug, Clone)]
pub(super) struct Purchase<'a> {
    /// Days since 1970.
    pub(super) day: i64,
    pub(super) amount: i64,
    /// Its description keys, none of them empty.
    keys: Vec<&'a str>,
}

pub(super) fn day_number(day: Date) -> i64 {
    i64::from((day - date(1970, 1, 1)).get_days())
}

impl<'a> Purchase<'a> {
    pub(super) fn of_record(record: &'a Incoming) -> Self {
        Self::new(
            record.posted_on,
            record.amount_minor,
            &[&record.description_key],
        )
    }

    pub(super) fn of_candidate(candidate: &'a Candidate) -> Self {
        let own = candidate.own_key.as_deref().unwrap_or_default();
        let keys = [own, &candidate.description_key];
        Self::new(candidate.posted_on, candidate.amount_minor, &keys)
    }

    fn new(posted_on: Date, amount: i64, keys: &[&'a str]) -> Self {
        let keys = keys.iter().copied().filter(|key| !key.is_empty());
        Self {
            day: day_number(posted_on),
            amount,
            keys: keys.collect(),
        }
    }

    /// Whether both are described by one key.
    pub(super) fn shares_key(&self, other: &Self) -> bool {
        self.keys.iter().any(|key| other.keys.contains(key))
    }

    /// Whether both are described, and by different keys.
    pub(super) fn differs_in_key(&self, other: &Self) -> bool {
        !self.keys.is_empty() && !other.keys.is_empty() && !self.shares_key(other)
    }
}

/// How far a purchase is from the one it was looked for by: in days, then in
/// amount.
pub(super) type Apart = (i64, u128);

/// Of a purchase and those looked for near it, which are the pending ones.
#[derive(Debug, Clone, Copy)]
pub(super) enum Pending {
    Itself,
    Others,
}

/// Some purchases by day and amount, and by day, key and amount. Each list keeps
/// the order they were given in, which says which of several as near comes first.
pub(super) struct Nearby<'a> {
    by_amount: HashMap<(i64, i64), Vec<usize>>,
    by_key: HashMap<(&'a str, i64), BTreeMap<i64, Vec<usize>>>,
    order: HashMap<usize, usize>,
}

impl<'a> Nearby<'a> {
    /// An index of the `purchases` at `places`; those `by_key` accepts are found by
    /// their key too.
    pub(super) fn new(
        purchases: &[Purchase<'a>],
        places: impl IntoIterator<Item = usize>,
        by_key: impl Fn(usize) -> bool,
    ) -> Self {
        let mut index = Self {
            by_amount: HashMap::new(),
            by_key: HashMap::new(),
            order: HashMap::new(),
        };
        for (order, place) in places.into_iter().enumerate() {
            let Purchase { day, amount, keys } = &purchases[place];
            index.order.insert(place, order);
            let same_amount = index.by_amount.entry((*day, *amount)).or_default();
            same_amount.push(place);
            for key in keys.iter().filter(|_| by_key(place)) {
                let same_key = index.by_key.entry((*key, *day)).or_default();
                same_key.entry(*amount).or_default().push(place);
            }
        }
        index
    }

    /// The `most` nearest to `purchase` that `accept` takes, within the tolerated
    /// days: those of its amount, and those of its key with an amount that `pending`
    /// may have posted with. Of thousands of them no more than a few times `most`
    /// are ever listed.
    pub(super) fn nearest(
        &self,
        purchase: &Purchase<'_>,
        pending: Pending,
        most: usize,
        accept: impl Fn(usize) -> bool,
    ) -> Vec<(Apart, usize)> {
        let mut found = Vec::new();
        for days in 0..=DATE_TOLERANCE_DAYS {
            let mut as_near: BTreeSet<(u128, usize, usize)> = BTreeSet::new();
            for day in BTreeSet::from([purchase.day - days, purchase.day + days]) {
                let same_amount = self.by_amount.get(&(day, purchase.amount));
                let same_amount = same_amount.into_iter().flatten().map(|&place| (0, place));
                let accepted = same_amount.filter(|&(_, place)| accept(place));
                as_near.extend(accepted.take(most).map(|one| self.ranked(one)));
                for key in &purchase.keys {
                    let Some(amounts) = self.by_key.get(&(*key, day)) else {
                        continue;
                    };
                    for side in sides(amounts, purchase.amount, pending) {
                        let accepted = side.filter(|&(_, place)| accept(place));
                        as_near.extend(accepted.take(most).map(|one| self.ranked(one)));
                    }
                }
            }
            let room = most - found.len();
            let nearest = as_near.into_iter().take(room);
            found.extend(nearest.map(|(amount, _, place)| ((days, amount), place)));
            if found.len() == most {
                break;
            }
        }
        found
    }

    fn ranked(&self, (amount, place): (u128, usize)) -> (u128, usize, usize) {
        (amount, self.order[&place], place)
    }
}

/// How far from `amount`, and where, those of `amounts` are that fit it, below and
/// above it, the nearest first. The farther one is the less it fits, so each side
/// ends at the first that doesn't.
fn sides(amounts: &BTreeMap<i64, Vec<usize>>, amount: i64, pending: Pending) -> [Side<'_>; 2] {
    let above = (Bound::Excluded(amount), Bound::Unbounded);
    [
        side(amounts.range(..amount).rev(), amount, pending),
        side(amounts.range(above), amount, pending),
    ]
}

type Side<'b> = Box<dyn Iterator<Item = (u128, usize)> + 'b>;

fn side<'b>(
    outward: impl Iterator<Item = (&'b i64, &'b Vec<usize>)> + 'b,
    amount: i64,
    pending: Pending,
) -> Side<'b> {
    let fitting = outward.take_while(move |(other, _)| match pending {
        Pending::Itself => within_successor_tolerance(amount, **other),
        Pending::Others => within_successor_tolerance(**other, amount),
    });
    Box::new(fitting.flat_map(move |(other, places)| {
        let apart = (i128::from(*other) - i128::from(amount)).unsigned_abs();
        places.iter().map(move |&place| (apart, place))
    }))
}
