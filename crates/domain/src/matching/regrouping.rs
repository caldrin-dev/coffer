//! Alike purchases whose records could be paired another way: a record of one
//! connection may belong in a transaction that connection doesn't report, however
//! many alike transactions stand between their days.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use jiff::civil::Date;

use super::nearby::day_number;
use super::{DATE_TOLERANCE_DAYS, MOST_CANDIDATES};
use crate::ids::TransactionId;

/// How many days before and after a record alike transactions are followed.
pub const REGROUPED_DAYS: i64 = 90;

/// A transaction that some other connection reports, as one connection sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shared {
    pub transaction: TransactionId,
    /// The day it shows and those of the others' records in it: it may show the
    /// day of the connection's own record, which is not where another would fit.
    pub days: Vec<Date>,
    /// The description keys it is known by, whoever's: that of the description it
    /// shows and those of its records.
    pub keys: Vec<String>,
    /// The days of the connection's own records in it.
    pub own: Vec<Date>,
}

/// The transactions of one amount, as one connection sees them.
#[derive(Debug, Default)]
pub struct Regrouping {
    shared: Vec<Shared>,
    /// Their places in `shared`, by each of their keys, not empty, and days.
    alike: HashMap<String, BTreeMap<i64, Vec<usize>>>,
}

impl Regrouping {
    #[must_use]
    pub fn new(shared: impl IntoIterator<Item = Shared>) -> Self {
        let shared: Vec<Shared> = shared.into_iter().collect();
        let mut alike: HashMap<String, BTreeMap<i64, Vec<usize>>> = HashMap::new();
        for (place, one) in shared.iter().enumerate() {
            let days: BTreeSet<i64> = one.days.iter().map(|day| day_number(*day)).collect();
            let keys: BTreeSet<&String> = one.keys.iter().filter(|key| !key.is_empty()).collect();
            for key in keys {
                let by_day = alike.entry(key.clone()).or_default();
                for day in &days {
                    by_day.entry(*day).or_default().push(place);
                }
            }
        }
        Self { shared, alike }
    }

    /// The transactions the connection doesn't report that would have a record of
    /// it if its record of `day` and `key` went elsewhere: to one of them, or to one
    /// it does report, whose own record then goes on in the same way, each to one of
    /// its key within [`DATE_TOLERANCE_DAYS`]. A record that goes on may go by any key
    /// of the transaction it leaves: they were taken for one purchase's.
    /// The nearest to `day` first, then by id, at most [`MOST_CANDIDATES`].
    #[must_use]
    pub fn reached_from(&self, day: Date, key: &str) -> Vec<TransactionId> {
        let start = day_number(day);
        let mut found: BTreeSet<(i64, TransactionId)> = BTreeSet::new();
        // A day's transactions of one key are all reached together.
        let mut reached: HashSet<(&str, i64)> = HashSet::new();
        let mut asked: HashSet<(&str, i64)> = HashSet::from([(key, start)]);
        let mut next = vec![(key, start)];
        while let Some((key, from)) = next.pop() {
            let Some(by_day) = self.alike.get(key) else {
                continue;
            };
            let near = (from - DATE_TOLERANCE_DAYS)..=(from + DATE_TOLERANCE_DAYS);
            for (&on, places) in by_day.range(near) {
                if !reached.insert((key, on)) {
                    continue;
                }
                for one in places.iter().map(|&place| &self.shared[place]) {
                    if one.own.is_empty() {
                        let apart = one.days.iter().map(|day| (day_number(*day) - start).abs());
                        found.insert((apart.min().unwrap_or(0), one.transaction));
                        if found.len() > MOST_CANDIDATES {
                            found.pop_last();
                        }
                    }
                    for day in one.own.iter().map(|day| day_number(*day)) {
                        let steps = one.keys.iter().map(|key| (key.as_str(), day));
                        next.extend(steps.filter(|step| asked.insert(*step)));
                    }
                }
            }
        }
        found.into_iter().map(|(_, one)| one).collect()
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::{Regrouping, Shared};
    use crate::ids::TransactionId;
    use crate::matching::MOST_CANDIDATES;

    const FARE: &str = "METRO TRANSIT";
    const PARKING: &str = "CITY PARKING";

    fn shared(day: i8, own: &[i8]) -> Shared {
        Shared {
            transaction: TransactionId::new(),
            days: vec![date(2026, 10, day)],
            keys: vec![FARE.into()],
            own: own.iter().map(|day| date(2026, 10, *day)).collect(),
        }
    }

    #[test]
    fn a_record_moves_on_through_those_that_have_one() {
        let first = shared(1, &[]);
        let alike = [
            first.clone(),
            shared(2, &[2]),
            shared(5, &[6]),
            shared(9, &[9]),
        ];
        let group = Regrouping::new(alike);
        assert_eq!(
            group.reached_from(date(2026, 10, 13), FARE),
            [first.transaction],
            "13 to 9, 9 to 5, 6 to 2, 2 to 1"
        );
        assert_eq!(group.reached_from(date(2026, 10, 14), FARE), []);
    }

    #[test]
    fn a_record_fits_the_day_of_anothers_that_isnt_shown() {
        let first = shared(8, &[]);
        let mut between = shared(9, &[9]);
        between.days.push(date(2026, 10, 13));
        let group = Regrouping::new([first.clone(), between]);
        assert_eq!(
            group.reached_from(date(2026, 10, 14), FARE),
            [first.transaction]
        );
    }

    #[test]
    fn a_gap_of_more_than_four_days_ends_it() {
        let group = Regrouping::new([shared(1, &[]), shared(6, &[6]), shared(7, &[7])]);
        assert_eq!(group.reached_from(date(2026, 10, 8), FARE), []);
    }

    #[test]
    fn a_record_goes_on_by_any_words_of_the_purchase_it_leaves() {
        let fare = shared(6, &[]);
        let mut between = shared(7, &[7]);
        assert_eq!(
            Regrouping::new([fare.clone(), between.clone()])
                .reached_from(date(2026, 10, 8), PARKING),
            [],
            "nothing is known by those words"
        );
        between.keys.push(PARKING.into());
        let group = Regrouping::new([fare.clone(), between]);
        assert_eq!(
            group.reached_from(date(2026, 10, 8), PARKING),
            [fare.transaction]
        );
    }

    #[test]
    fn records_without_words_are_not_alike() {
        let mut silent = shared(6, &[]);
        silent.keys = vec![String::new()];
        let group = Regrouping::new([silent]);
        assert_eq!(group.reached_from(date(2026, 10, 6), ""), []);
    }

    #[test]
    fn the_nearest_are_kept() {
        let near = shared(10, &[]);
        let many = (0..100).map(|_| shared(9, &[]));
        let group = Regrouping::new(many.chain([near.clone()]));
        let found = group.reached_from(date(2026, 10, 11), FARE);
        assert_eq!(found.len(), MOST_CANDIDATES);
        assert_eq!(found[0], near.transaction);
    }
}
