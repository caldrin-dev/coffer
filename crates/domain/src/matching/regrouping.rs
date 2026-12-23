//! Purchases of one amount whose records could be paired another way: a record of
//! one connection may belong in a transaction that connection doesn't report, however
//! many others stand between their days. Words decide nothing here: two providers
//! rarely word one purchase alike.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use jiff::civil::Date;

use super::nearby::day_number;
use super::{DATE_TOLERANCE_DAYS, MOST_CANDIDATES};
use crate::ids::TransactionId;

/// How many days before and after a record others of its amount are followed.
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

/// What a record that fits a day can take the place of.
#[derive(Debug, Default)]
struct OfDay {
    /// The transactions without a record of the connection: the first by id, as
    /// many as are ever listed.
    ends: BTreeSet<TransactionId>,
    /// The days of the connection's records in the others, which would go on.
    onward: BTreeSet<i64>,
}

/// The transactions of one amount, as one connection sees them.
#[derive(Debug, Default)]
pub struct Regrouping {
    by_day: BTreeMap<i64, OfDay>,
    /// How many transactions are kept of a day, and found for a record.
    most: usize,
}

impl Regrouping {
    /// `answered` is the most others that one of these transactions was told apart from:
    /// as many more are found, so that they never crowd out one to ask about.
    #[must_use]
    pub fn new(shared: impl IntoIterator<Item = Shared>, answered: usize) -> Self {
        let most = MOST_CANDIDATES.saturating_add(answered);
        let mut by_day: BTreeMap<i64, OfDay> = BTreeMap::new();
        for one in shared {
            let days: BTreeSet<i64> = one.days.iter().map(|day| day_number(*day)).collect();
            for day in days {
                let of_day = by_day.entry(day).or_default();
                if one.own.is_empty() {
                    of_day.ends.insert(one.transaction);
                    if of_day.ends.len() > most {
                        of_day.ends.pop_last();
                    }
                }
                let own = one.own.iter().map(|day| day_number(*day));
                of_day.onward.extend(own);
            }
        }
        Self { by_day, most }
    }

    /// The transactions the connection doesn't report that would have a record of
    /// it if its record of `day` went elsewhere: to one of them, or to one it does
    /// report, whose own record then goes on in the same way, each within
    /// [`DATE_TOLERANCE_DAYS`] and none further than [`REGROUPED_DAYS`] from `day`.
    /// The nearest to `day` first, then by id, at most [`MOST_CANDIDATES`] and as many as
    /// were answered.
    #[must_use]
    pub fn reached_from(&self, day: Date) -> Vec<TransactionId> {
        let start = day_number(day);
        let (first, last) = (start - REGROUPED_DAYS, start + REGROUPED_DAYS);
        let mut found: HashMap<TransactionId, i64> = HashMap::new();
        // A day's transactions are all reached together, so this takes as many steps as
        // there are days, however many transactions they have.
        let mut reached: HashSet<i64> = HashSet::new();
        let mut asked: HashSet<i64> = HashSet::from([start]);
        let mut next = vec![start];
        while let Some(from) = next.pop() {
            let near = first.max(from - DATE_TOLERANCE_DAYS)..=last.min(from + DATE_TOLERANCE_DAYS);
            for (&on, of_day) in self.by_day.range(near) {
                if !reached.insert(on) {
                    continue;
                }
                let apart = (on - start).abs();
                for end in &of_day.ends {
                    let nearest = found.entry(*end).or_insert(apart);
                    *nearest = apart.min(*nearest);
                }
                let onward = of_day.onward.range(first..=last);
                next.extend(onward.filter(|day| asked.insert(**day)));
            }
        }
        let mut found: Vec<(i64, TransactionId)> =
            found.into_iter().map(|(one, apart)| (apart, one)).collect();
        found.sort_unstable();
        found.truncate(self.most);
        found.into_iter().map(|(_, one)| one).collect()
    }
}

#[cfg(test)]
mod tests {
    use jiff::ToSpan as _;
    use jiff::civil::date;

    use super::{REGROUPED_DAYS, Regrouping, Shared};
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
        let group = Regrouping::new(alike, 0);
        assert_eq!(
            group.reached_from(date(2026, 10, 13)),
            [first.transaction],
            "13 to 9, 9 to 5, 6 to 2, 2 to 1"
        );
        assert_eq!(group.reached_from(date(2026, 10, 14)), []);
    }

    #[test]
    fn a_record_fits_the_day_of_anothers_that_isnt_shown() {
        let first = shared(8, &[]);
        let mut between = shared(9, &[9]);
        between.days.push(date(2026, 10, 13));
        let group = Regrouping::new([first.clone(), between], 0);
        assert_eq!(group.reached_from(date(2026, 10, 14)), [first.transaction]);
    }

    #[test]
    fn a_gap_of_more_than_four_days_ends_it() {
        let group = Regrouping::new([shared(1, &[]), shared(6, &[6]), shared(7, &[7])], 0);
        assert_eq!(group.reached_from(date(2026, 10, 8)), []);
    }

    #[test]
    fn it_ends_ninety_days_away() {
        let start = date(2026, 10, 1);
        // One every fourth day, and at `end` one the connection doesn't report.
        let reaches = |end: i64| {
            let on = |days: i64| start + days.days();
            let between = (1..end).step_by(4).map(|days| Shared {
                transaction: TransactionId::new(),
                days: vec![on(days)],
                own: vec![on(days)],
            });
            let last = Shared {
                transaction: TransactionId::new(),
                days: vec![on(end)],
                own: Vec::new(),
            };
            let found = Regrouping::new(between.chain([last.clone()]), 0).reached_from(start);
            found == [last.transaction]
        };
        assert!(reaches(REGROUPED_DAYS));
        assert!(!reaches(REGROUPED_DAYS + 1));
    }

    #[test]
    fn the_nearest_are_kept() {
        let near = shared(10, &[]);
        let many = (0..100).map(|_| shared(9, &[]));
        let group = Regrouping::new(many.chain([near.clone()]), 0);
        let found = group.reached_from(date(2026, 10, 11));
        assert_eq!(found.len(), MOST_CANDIDATES);
        assert_eq!(found[0], near.transaction);
    }
}
