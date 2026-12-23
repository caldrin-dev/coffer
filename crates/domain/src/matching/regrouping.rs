//! Alike purchases, of one amount and key, whose records could be paired another
//! way: a transaction only one connection reports may be the same purchase as one
//! it doesn't report, however many alike transactions stand between their days.

use std::collections::{BTreeMap, BTreeSet, HashSet};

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
    /// The days of the connection's own records in it.
    pub own: Vec<Date>,
}

/// The alike transactions of one amount and key, as one connection sees them.
#[derive(Debug, Default)]
pub struct Regrouping {
    alike: Vec<Shared>,
    /// Their places in `alike`, by each of their days.
    by_day: BTreeMap<i64, Vec<usize>>,
}

impl Regrouping {
    #[must_use]
    pub fn new(alike: impl IntoIterator<Item = Shared>) -> Self {
        let alike: Vec<Shared> = alike.into_iter().collect();
        let mut by_day: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
        for (place, one) in alike.iter().enumerate() {
            let days: BTreeSet<Date> = one.days.iter().copied().collect();
            for day in days {
                by_day.entry(day_number(day)).or_default().push(place);
            }
        }
        Self { alike, by_day }
    }

    /// The transactions the connection doesn't report that would have a record of
    /// it if its record of `day` went elsewhere: to one of them, or to one it does
    /// report, whose own record then goes on in the same way, each within
    /// [`DATE_TOLERANCE_DAYS`]. Paired so, the purchases take one transaction fewer.
    /// The nearest to `day` first, then by id, at most [`MOST_CANDIDATES`].
    #[must_use]
    pub fn reached_from(&self, day: Date) -> Vec<TransactionId> {
        let start = day_number(day);
        let mut found: BTreeSet<(i64, TransactionId)> = BTreeSet::new();
        // A day's transactions are all reached together.
        let mut reached: HashSet<i64> = HashSet::new();
        let mut asked: HashSet<i64> = HashSet::from([start]);
        let mut next = vec![start];
        while let Some(from) = next.pop() {
            let near = (from - DATE_TOLERANCE_DAYS)..=(from + DATE_TOLERANCE_DAYS);
            for (&on, places) in self.by_day.range(near) {
                if !reached.insert(on) {
                    continue;
                }
                for one in places.iter().map(|&place| &self.alike[place]) {
                    if one.own.is_empty() {
                        let apart = one.days.iter().map(|day| (day_number(*day) - start).abs());
                        found.insert((apart.min().unwrap_or(0), one.transaction));
                        if found.len() > MOST_CANDIDATES {
                            found.pop_last();
                        }
                    }
                    let own = one.own.iter().map(|day| day_number(*day));
                    next.extend(own.filter(|day| asked.insert(*day)));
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

    fn shared(day: i8, own: &[i8]) -> Shared {
        Shared {
            transaction: TransactionId::new(),
            days: vec![date(2026, 10, day)],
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
            group.reached_from(date(2026, 10, 13)),
            [first.transaction],
            "13 to 9, 9 to 5, 6 to 2, 2 to 1"
        );
        assert!(group.reached_from(date(2026, 10, 14)).is_empty());
    }

    #[test]
    fn a_record_fits_the_day_of_anothers_that_isnt_shown() {
        let first = shared(8, &[]);
        let mut between = shared(9, &[9]);
        between.days.push(date(2026, 10, 13));
        let group = Regrouping::new([first.clone(), between]);
        assert_eq!(group.reached_from(date(2026, 10, 14)), [first.transaction]);
    }

    #[test]
    fn a_gap_of_more_than_four_days_ends_it() {
        let group = Regrouping::new([shared(1, &[]), shared(6, &[6]), shared(7, &[7])]);
        assert!(group.reached_from(date(2026, 10, 8)).is_empty());
    }

    #[test]
    fn the_nearest_are_kept() {
        let near = shared(10, &[]);
        let many = (0..100).map(|_| shared(9, &[]));
        let group = Regrouping::new(many.chain([near.clone()]));
        let found = group.reached_from(date(2026, 10, 11));
        assert_eq!(found.len(), MOST_CANDIDATES);
        assert_eq!(found[0], near.transaction);
    }
}
