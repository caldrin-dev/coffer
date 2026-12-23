//! What lies near a record: a purchase's day, amount and words, and an index
//! that finds those that could be the same one without comparing them all.

use std::collections::{BTreeMap, BTreeSet};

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

    pub(super) fn within_days(&self, other: &Self) -> bool {
        (self.day - other.day).abs() <= DATE_TOLERANCE_DAYS
    }

    pub(super) fn shares_key(&self, other: &Self) -> bool {
        self.keys.iter().any(|key| other.keys.contains(key))
    }

    /// Whether both are described, and by different keys.
    pub(super) fn differs_in_key(&self, other: &Self) -> bool {
        !self.keys.is_empty() && !other.keys.is_empty() && !self.shares_key(other)
    }

    /// Whether `posted` may be what this pending purchase became under the same
    /// key, whatever their days.
    pub(super) fn may_post_as(&self, posted: &Self) -> bool {
        self.shares_key(posted) && within_successor_tolerance(self.amount, posted.amount)
    }
}

/// Purchases by amount and by key, each list in the order of their days.
pub(super) struct Nearby<'a> {
    purchases: &'a [Purchase<'a>],
    by_amount: BTreeMap<i64, Vec<usize>>,
    by_key: BTreeMap<&'a str, Vec<usize>>,
}

impl<'a> Nearby<'a> {
    pub(super) fn new(purchases: &'a [Purchase<'a>]) -> Self {
        let mut places: Vec<usize> = (0..purchases.len()).collect();
        places.sort_by_key(|&place| purchases[place].day);
        let mut by_amount: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
        let mut by_key: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for place in places {
            let purchase = &purchases[place];
            by_amount.entry(purchase.amount).or_default().push(place);
            for &key in &purchase.keys {
                by_key.entry(key).or_default().push(place);
            }
        }
        Self {
            purchases,
            by_amount,
            by_key,
        }
    }

    /// The places of those within the tolerated days of `purchase` that share its
    /// amount or a key.
    pub(super) fn of(&self, purchase: &Purchase<'_>) -> BTreeSet<usize> {
        let same_amount = self.by_amount.get(&purchase.amount);
        let same_key = purchase.keys.iter().filter_map(|key| self.by_key.get(key));
        let first = purchase.day - DATE_TOLERANCE_DAYS;
        same_amount
            .into_iter()
            .chain(same_key)
            .flat_map(|places| {
                let from = places.partition_point(|&place| self.purchases[place].day < first);
                places[from..]
                    .iter()
                    .copied()
                    .take_while(|&place| self.purchases[place].within_days(purchase))
            })
            .collect()
    }
}
