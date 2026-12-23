//! Pairing purchases that only their day tells apart, one for one.

use std::cmp::Reverse;

use super::DATE_TOLERANCE_DAYS;

/// The most combinations compared for the fewest days apart, some 4,000 alike
/// on each side with never more than four days between two. A provider that
/// sends more still has them paired one for one, first come first served.
const MOST_COMPARED: usize = 1 << 24;

/// What a pair counts for, against a day apart: more than all the days of a
/// pairing together, so a pairing with more pairs always wins.
const PAIR: i64 = 1 << 32;

/// The step that is best from a place in both lists.
#[derive(Clone, Copy)]
enum Step {
    Pair,
    SkipLeft,
    SkipRight,
}

/// Pairs `left` with `right`, two sorted lists of days, as places in them: as
/// many pairs of at most [`DATE_TOLERANCE_DAYS`] apart as there can be, then
/// the fewest days apart in total, then the earliest.
///
/// Crossing two pairs never brings either total closer, so only pairings that
/// keep both lists' order are compared.
pub(super) fn pair_by_day(left: &[i64], right: &[i64]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let (mut from_left, mut from_right) = (0, 0);
    while from_left < left.len() && from_right < right.len() {
        let (to_left, to_right) = stretch_end(left, right, from_left, from_right);
        let some_left = &left[from_left..to_left];
        let some_right = &right[from_right..to_right];
        let compared = some_left.len().saturating_mul(some_right.len());
        let found = if compared <= MOST_COMPARED {
            closest(some_left, some_right)
        } else {
            first_come(some_left, some_right)
        };
        pairs.extend(
            found
                .into_iter()
                .map(|(l, r)| (from_left + l, from_right + r)),
        );
        (from_left, from_right) = (to_left, to_right);
    }
    pairs
}

/// Where the days from these places on first leave a gap no pair can span.
fn stretch_end(left: &[i64], right: &[i64], mut l: usize, mut r: usize) -> (usize, usize) {
    let mut last: Option<i64> = None;
    loop {
        let next = match (left.get(l), right.get(r)) {
            (Some(a), Some(b)) => *a.min(b),
            (Some(day), None) | (None, Some(day)) => *day,
            (None, None) => return (l, r),
        };
        if last.is_some_and(|last| next - last > DATE_TOLERANCE_DAYS) {
            return (l, r);
        }
        last = Some(next);
        if left.get(l) == Some(&next) {
            l += 1;
        } else {
            r += 1;
        }
    }
}

/// The best pairing, by comparing every one that keeps the order.
fn closest(left: &[i64], right: &[i64]) -> Vec<(usize, usize)> {
    let width = right.len();
    let mut steps = vec![Step::SkipLeft; left.len() * width];
    // The best total from each place of `right` on, for the rows of `left`
    // after the one being filled.
    let mut after = vec![0_i64; width + 1];
    for (l, a) in left.iter().enumerate().rev() {
        let mut row = vec![0_i64; width + 1];
        for (r, b) in right.iter().enumerate().rev() {
            let apart = (a - b).abs();
            let pair = (apart <= DATE_TOLERANCE_DAYS).then(|| after[r + 1] + PAIR - apart);
            let skip_left = (Some(after[r]), Step::SkipLeft);
            let skip_right = (Some(row[r + 1]), Step::SkipRight);
            // Of equal totals the first listed wins: the earliest pair, then what
            // leaves out the earlier day, which later ones are farther from.
            let choices = if a < b {
                [(pair, Step::Pair), skip_left, skip_right]
            } else {
                [(pair, Step::Pair), skip_right, skip_left]
            };
            if let Some((Some(best), step)) =
                choices.into_iter().min_by_key(|(total, _)| Reverse(*total))
            {
                row[r] = best;
                steps[l * width + r] = step;
            }
        }
        after = row;
    }
    let mut pairs = Vec::new();
    let (mut l, mut r) = (0, 0);
    while l < left.len() && r < width {
        match steps[l * width + r] {
            Step::Pair => {
                pairs.push((l, r));
                l += 1;
                r += 1;
            }
            Step::SkipLeft => l += 1,
            Step::SkipRight => r += 1,
        }
    }
    pairs
}

/// As many pairs as there can be, each the earliest that fits.
fn first_come(left: &[i64], right: &[i64]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let (mut l, mut r) = (0, 0);
    while let (Some(a), Some(b)) = (left.get(l), right.get(r)) {
        if (a - b).abs() <= DATE_TOLERANCE_DAYS {
            pairs.push((l, r));
            l += 1;
            r += 1;
        } else if a < b {
            l += 1;
        } else {
            r += 1;
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;

    use super::{DATE_TOLERANCE_DAYS, closest, first_come, pair_by_day};

    #[test]
    fn the_most_pairs_come_before_the_closest() {
        // The 5th with the 5th leaves the 9th nobody.
        assert_eq!(pair_by_day(&[5, 9], &[1, 5]), [(0, 0), (1, 1)]);
    }

    #[test]
    fn the_closest_come_before_the_earliest() {
        assert_eq!(pair_by_day(&[5], &[3, 5, 6]), [(0, 1)]);
        assert_eq!(pair_by_day(&[3, 5], &[5]), [(1, 0)]);
        assert_eq!(pair_by_day(&[5], &[4, 6]), [(0, 0)], "the earliest of two");
        assert_eq!(pair_by_day(&[5, 5], &[5]), [(0, 0)]);
    }

    #[test]
    fn days_too_far_apart_never_pair() {
        assert_eq!(pair_by_day(&[1, 20], &[6, 24]), [(1, 1)]);
        assert_eq!(pair_by_day(&[], &[1]), []);
    }

    /// The most pairs and, among those, the fewest days, by trying everything.
    fn best(left: &[i64], right: &[i64]) -> (usize, i64) {
        let Some((day, rest)) = left.split_first() else {
            return (0, 0);
        };
        let mut found = best(rest, right);
        for (place, other) in right.iter().enumerate() {
            let apart = (day - other).abs();
            if apart > DATE_TOLERANCE_DAYS {
                continue;
            }
            let mut others = right.to_vec();
            others.remove(place);
            let (pairs, days) = best(rest, &others);
            if (pairs + 1, -(days + apart)) > (found.0, -found.1) {
                found = (pairs + 1, days + apart);
            }
        }
        found
    }

    proptest::proptest! {
        #[test]
        fn no_pairing_is_better(
            mut left in vec(0_i64..16, 0..6),
            mut right in vec(0_i64..16, 0..6),
        ) {
            left.sort_unstable();
            right.sort_unstable();
            let pairs = pair_by_day(&left, &right);
            let days = pairs.iter().map(|&(l, r)| (left[l] - right[r]).abs()).sum::<i64>();
            proptest::prop_assert_eq!((pairs.len(), days), best(&left, &right));
            proptest::prop_assert_eq!(&closest(&left, &right), &pairs);
            proptest::prop_assert_eq!(first_come(&left, &right).len(), pairs.len());
        }
    }
}
