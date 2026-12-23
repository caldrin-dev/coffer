//! Which purchase a bank reports may be one that a person entered by hand (spec §8.4, M9).
//!
//! Nothing here joins the two: a person is asked. One entered purchase is asked about with one
//! reported purchase, so three coffees entered and the same three reported are three questions.
//! They are paired by day as purchases that only their day tells apart are, and words choose
//! only between pairs as many days apart.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::nearby::day_number;
use super::pairing::pair_by_day;
use super::{DATE_TOLERANCE_DAYS, MIN_TOKEN_LETTERS};
use crate::ids::TransactionId;

/// The most pairs of one two days whose words are compared. More alike than that, nobody could
/// tell them apart by their words either: they are paired in order.
const MOST_WORDED: usize = 1 << 16;

/// A purchase of the account, as it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub amount_minor: i64,
    /// See [`words_of`].
    pub words: BTreeSet<String>,
    /// It is new, or shows something new. A pair is asked about once one of its sides is.
    pub changed: bool,
}

/// The words of three or more ASCII letters in `texts`, uppercased.
pub fn words_of<'t>(texts: impl IntoIterator<Item = &'t str>) -> BTreeSet<String> {
    texts
        .into_iter()
        .flat_map(|text| text.split(|c: char| !c.is_ascii_alphabetic()))
        .filter(|word| word.len() >= MIN_TOKEN_LETTERS)
        .map(str::to_ascii_uppercase)
        .collect()
}

/// The pairs `(entered, reported)` to ask about, each transaction in one at most: of one
/// amount, at most [`DATE_TOLERANCE_DAYS`] apart, one of the two changed, and not told `apart`.
///
/// The caller leaves out those that are in a question already.
#[must_use]
pub fn pair_by_hand(
    entered: &[Shown],
    reported: &[Shown],
    apart: impl Fn(TransactionId, TransactionId) -> bool,
) -> Vec<(TransactionId, TransactionId)> {
    let mut by_amount: BTreeMap<i64, (Vec<&Shown>, Vec<&Shown>)> = BTreeMap::new();
    for one in entered {
        by_amount.entry(one.amount_minor).or_default().0.push(one);
    }
    for one in reported {
        if let Some((_, reported)) = by_amount.get_mut(&one.amount_minor) {
            reported.push(one);
        }
    }
    let mut pairs = Vec::new();
    for (entered, reported) in by_amount.into_values() {
        let (new, known): (Vec<_>, Vec<_>) = reported.into_iter().partition(|one| one.changed);
        let mut sides = Sides::new(entered, new);
        pairs.extend(sides.pair(&apart));
        // What a person has just entered may be what was reported before.
        let entered = sides.entered.into_values().flatten();
        let entered = entered.filter(|one| one.changed).collect();
        pairs.extend(Sides::new(entered, known).pair(&apart));
    }
    pairs
}

/// Purchases of one day, in id order.
type ByDay<'a> = BTreeMap<i64, Vec<&'a Shown>>;

fn by_day(mut purchases: Vec<&Shown>) -> ByDay<'_> {
    purchases.sort_unstable_by_key(|one| one.transaction);
    let mut days = ByDay::new();
    for one in purchases {
        days.entry(day_number(one.posted_on)).or_default().push(one);
    }
    days
}

/// The days of `purchases`, one for each.
fn days_of(purchases: &ByDay<'_>) -> Vec<i64> {
    let days = purchases.iter();
    days.flat_map(|(day, those)| those.iter().map(|_| *day))
        .collect()
}

/// How many words the two share.
fn shared(one: &Shown, other: &Shown) -> usize {
    one.words.intersection(&other.words).count()
}

/// The purchases of one amount that aren't paired yet.
struct Sides<'a> {
    entered: ByDay<'a>,
    reported: ByDay<'a>,
}

impl<'a> Sides<'a> {
    fn new(entered: Vec<&'a Shown>, reported: Vec<&'a Shown>) -> Self {
        Self {
            entered: by_day(entered),
            reported: by_day(reported),
        }
    }

    /// Takes out as many pairs as there can be, the closest ones.
    fn pair(
        &mut self,
        apart: &impl Fn(TransactionId, TransactionId) -> bool,
    ) -> Vec<(TransactionId, TransactionId)> {
        let (left, right) = (days_of(&self.entered), days_of(&self.reported));
        let mut wanted: BTreeMap<(i64, i64), usize> = BTreeMap::new();
        for (l, r) in pair_by_day(&left, &right) {
            *wanted.entry((left[l], right[r])).or_default() += 1;
        }
        let mut pairs = Vec::new();
        let mut refused = false;
        for (days, count) in wanted {
            let found = self.of_days(days, count, apart);
            refused |= found.len() < count;
            pairs.extend(found);
        }
        for pair in &mut pairs {
            self.prefer_words(pair, apart);
        }
        // Without a pair told apart, whatever is left has nothing near enough.
        if refused {
            pairs.extend(self.nearest_left(apart));
        }
        let ids = pairs.into_iter();
        ids.map(|(one, other)| (one.transaction, other.transaction))
            .collect()
    }

    /// Takes out up to `count` pairs of these two days, those that share the most words first.
    fn of_days(
        &mut self,
        (entered_on, reported_on): (i64, i64),
        count: usize,
        apart: &impl Fn(TransactionId, TransactionId) -> bool,
    ) -> Vec<(&'a Shown, &'a Shown)> {
        let (Some(entered), Some(reported)) = (
            self.entered.get_mut(&entered_on),
            self.reported.get_mut(&reported_on),
        ) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        if entered.len().saturating_mul(reported.len()) <= MOST_WORDED {
            let mut ranked = Vec::new();
            for one in entered.iter() {
                for other in reported.iter() {
                    if !apart(one.transaction, other.transaction) {
                        let rank = (one.transaction, other.transaction);
                        ranked.push((Reverse(shared(one, other)), rank, *one, *other));
                    }
                }
            }
            ranked.sort_unstable_by_key(|(words, rank, ..)| (*words, *rank));
            let mut taken = BTreeSet::new();
            for (_, (id, other_id), one, other) in ranked {
                if found.len() < count && !taken.contains(&id) && !taken.contains(&other_id) {
                    taken.extend([id, other_id]);
                    found.push((one, other));
                }
            }
            entered.retain(|one| !taken.contains(&one.transaction));
            reported.retain(|one| !taken.contains(&one.transaction));
        } else {
            entered.retain(|one| {
                let free = |other: &&Shown| !apart(one.transaction, other.transaction);
                let place = reported.iter().position(free);
                match place.filter(|_| found.len() < count) {
                    Some(place) => {
                        found.push((*one, reported.remove(place)));
                        false
                    }
                    None => true,
                }
            });
        }
        found
    }

    /// Changes a side of `pair` for one left over that is as many days away, on the other side
    /// of the day, and shares more words.
    fn prefer_words(
        &mut self,
        pair: &mut (&'a Shown, &'a Shown),
        apart: &impl Fn(TransactionId, TransactionId) -> bool,
    ) {
        let (one, other) = *pair;
        let (on, other_on) = (day_number(one.posted_on), day_number(other.posted_on));
        if on == other_on {
            return;
        }
        if let Some(better) = swap(&mut self.reported, 2 * on - other_on, other, |new| {
            (!apart(one.transaction, new.transaction)).then(|| shared(one, new))
        }) {
            pair.1 = better;
        } else if let Some(better) = swap(&mut self.entered, 2 * other_on - on, one, |new| {
            (!apart(new.transaction, other.transaction)).then(|| shared(new, other))
        }) {
            pair.0 = better;
        }
    }

    /// Takes out, for each purchase entered that is left, the nearest one it isn't told apart
    /// from.
    fn nearest_left(
        &mut self,
        apart: &impl Fn(TransactionId, TransactionId) -> bool,
    ) -> Vec<(&'a Shown, &'a Shown)> {
        let mut found = Vec::new();
        for (on, entered) in &self.entered {
            for one in entered {
                let near = on - DATE_TOLERANCE_DAYS..=on + DATE_TOLERANCE_DAYS;
                let near = self.reported.range(near);
                let near =
                    near.flat_map(|(day, those)| those.iter().map(move |other| (day, other)));
                let free = near.filter(|(_, other)| !apart(one.transaction, other.transaction));
                let nearest = free.min_by_key(|(day, other)| {
                    let days = (*day - on).abs();
                    (days, Reverse(shared(one, other)), **day, other.transaction)
                });
                if let Some((day, other)) = nearest.map(|(day, other)| (*day, *other)) {
                    if let Some(those) = self.reported.get_mut(&day) {
                        those.retain(|left| left.transaction != other.transaction);
                    }
                    found.push((*one, other));
                }
            }
        }
        for (one, _) in &found {
            if let Some(those) = self.entered.get_mut(&day_number(one.posted_on)) {
                those.retain(|left| left.transaction != one.transaction);
            }
        }
        found
    }
}

/// Puts `current` back and takes out the first of `day` that shares the most words, if that is
/// more than `current` does. `words` is `None` for one that can't be chosen.
fn swap<'a>(
    left: &mut ByDay<'a>,
    day: i64,
    current: &'a Shown,
    words: impl Fn(&Shown) -> Option<usize>,
) -> Option<&'a Shown> {
    let now = words(current).unwrap_or(0);
    let those = left.get_mut(&day)?;
    let ranked = those.iter().enumerate();
    let ranked = ranked.filter_map(|(place, one)| Some((words(one)?, Reverse(place))));
    let (_, Reverse(place)) = ranked.max().filter(|(words, _)| *words > now)?;
    let better = those.remove(place);
    let back = left.entry(day_number(current.posted_on)).or_default();
    back.push(current);
    Some(better)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use jiff::civil::date;

    use super::{Shown, pair_by_hand, words_of};
    use crate::ids::TransactionId;

    fn on(day: i8, text: &str) -> Shown {
        Shown {
            transaction: TransactionId::new(),
            posted_on: date(2026, 10, day),
            amount_minor: -400,
            words: words_of([text]),
            changed: false,
        }
    }

    fn new(day: i8, text: &str) -> Shown {
        Shown {
            changed: true,
            ..on(day, text)
        }
    }

    /// The pairs found, as places in the two lists.
    fn places(
        entered: &[Shown],
        reported: &[Shown],
        apart: &[(usize, usize)],
    ) -> BTreeSet<(usize, usize)> {
        let place = |all: &[Shown], id| all.iter().position(|one| one.transaction == id).unwrap();
        let apart = |one, other| apart.contains(&(place(entered, one), place(reported, other)));
        let pairs = pair_by_hand(entered, reported, apart);
        let pairs = pairs.into_iter();
        pairs
            .map(|(one, other)| (place(entered, one), place(reported, other)))
            .collect()
    }

    #[test]
    fn three_entered_and_three_reported_are_three_pairs() {
        let entered = [on(5, "COFFEE"), on(5, "COFFEE"), on(6, "COFFEE")];
        let reported = [new(5, "CAFE"), new(6, "CAFE"), new(6, "CAFE")];
        let pairs = places(&entered, &reported, &[]);
        let one_each: BTreeSet<usize> = pairs.iter().map(|(_, reported)| *reported).collect();
        assert_eq!((pairs.len(), one_each.len()), (3, 3));
    }

    #[test]
    fn only_one_amount_within_four_days_pairs() {
        let other = Shown {
            amount_minor: -401,
            ..new(5, "COFFEE")
        };
        assert!(places(&[on(5, "COFFEE")], &[other, new(10, "COFFEE")], &[]).is_empty());
        let as_far_as_it_goes = places(&[on(5, "")], &[new(9, "")], &[]);
        assert_eq!(as_far_as_it_goes, BTreeSet::from([(0, 0)]));
    }

    #[test]
    fn the_nearest_day_wins_over_words() {
        let reported = [new(8, "CORNER CAFE"), new(6, "PARKING")];
        let pairs = places(&[on(5, "corner cafe")], &reported, &[]);
        assert_eq!(pairs, BTreeSet::from([(0, 1)]));
    }

    #[test]
    fn words_choose_between_equal_days() {
        let reported = [new(5, "PARKING"), new(5, "CORNER CAFE 12")];
        let pairs = places(&[on(5, "corner cafe")], &reported, &[]);
        assert_eq!(pairs, BTreeSet::from([(0, 1)]), "of the same day");

        let reported = [new(4, "PARKING"), new(6, "CORNER CAFE 12")];
        let pairs = places(&[on(5, "corner cafe")], &reported, &[]);
        assert_eq!(pairs, BTreeSet::from([(0, 1)]), "a day before and after");

        let entered = [on(4, "PARKING"), on(6, "CORNER CAFE")];
        let pairs = places(&entered, &[new(5, "corner cafe")], &[]);
        assert_eq!(pairs, BTreeSet::from([(1, 0)]), "of the entered ones");
    }

    #[test]
    fn a_pair_told_apart_leaves_each_to_another() {
        let entered = [on(5, ""), on(5, "")];
        let reported = [new(5, ""), new(5, "")];
        let pairs = places(&entered, &reported, &[(0, 0)]);
        assert_eq!(pairs, BTreeSet::from([(0, 1), (1, 0)]), "of one day");

        let pairs = places(&[on(5, "")], &[new(5, ""), new(7, "")], &[(0, 0)]);
        assert_eq!(pairs, BTreeSet::from([(0, 1)]), "of another day");
        assert!(places(&[on(5, "")], &[new(5, "")], &[(0, 0)]).is_empty());
    }

    #[test]
    fn a_pair_is_found_once_one_side_changed() {
        assert!(places(&[on(5, "")], &[on(5, "")], &[]).is_empty());
        assert_eq!(places(&[new(5, "")], &[on(5, "")], &[]).len(), 1);
        assert_eq!(places(&[on(5, "")], &[new(5, "")], &[]).len(), 1);
    }

    #[test]
    fn thousands_alike_are_paired_one_for_one() {
        let entered: Vec<Shown> = (0..1_000).map(|_| on(5, "COFFEE")).collect();
        let reported: Vec<Shown> = (0..1_000).map(|_| new(6, "COFFEE")).collect();
        assert_eq!(pair_by_hand(&entered, &reported, |_, _| false).len(), 1_000);
    }
}
