//! Sinking fund arithmetic (spec §6.7): money is set aside linearly from a
//! goal's start to its due date. Exact, in minor units: intermediates are
//! `i128`, and the one rounding is half-even, at the end.

use jiff::civil::Date;

use crate::plan::days_between;

/// How much of `target_minor` has been set aside at `at`: target × elapsed
/// days / total days, the elapsed days clamped to the period, rounded
/// half-even. A period of no days, which validation refuses, accrues
/// everything on its due date and nothing before.
#[must_use]
pub fn goal_accrued(target_minor: i64, start_on: Date, due_on: Date, at: Date) -> i64 {
    let total = days_between(start_on, due_on);
    if total <= 0 {
        return if at >= due_on { target_minor } else { 0 };
    }
    let elapsed = days_between(start_on, at).clamp(0, total);
    let exact = div_half_even(
        i128::from(target_minor) * i128::from(elapsed),
        i128::from(total),
    );
    // elapsed <= total puts the exact value between 0 and the target, both
    // integers, so rounding it stays there and fits: the fallback never runs.
    i64::try_from(exact).unwrap_or(target_minor)
}

/// `numerator / denominator`, which must be positive, rounded half-even.
pub(crate) fn div_half_even(numerator: i128, denominator: i128) -> i128 {
    let floor = numerator.div_euclid(denominator);
    let twice_rest = numerator.rem_euclid(denominator) * 2;
    let round_up =
        twice_rest > denominator || (twice_rest == denominator && floor.rem_euclid(2) == 1);
    floor + i128::from(round_up)
}

/// What is left of `target_minor` after `spent_minor`, never below zero and
/// never above the target. `spent_minor` is positive for money spent, netted
/// of refunds; a negative value counts as nothing spent.
#[must_use]
pub fn goal_remaining(target_minor: i64, spent_minor: i64) -> i64 {
    let spent_minor = spent_minor.max(0);
    target_minor.saturating_sub(spent_minor).max(0)
}

/// The cash a goal holds back at `at`: what has accrued less what was spent,
/// never below zero and never above what remains of the target.
#[must_use]
pub fn goal_need(
    target_minor: i64,
    spent_minor: i64,
    start_on: Date,
    due_on: Date,
    at: Date,
) -> i64 {
    let spent_minor = spent_minor.max(0);
    let unspent = goal_accrued(target_minor, start_on, due_on, at).saturating_sub(spent_minor);
    goal_remaining(target_minor, spent_minor).min(unspent.max(0))
}

/// Money a cover took from a goal (money redesign §10.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalDraw {
    /// The day it was taken.
    pub on: Date,
    /// Positive; anything below 0 counts as nothing.
    pub amount_minor: i64,
}

/// What a goal should have set aside at `at`: [`goal_need`], less what `draws` still leave it
/// short of, never below 0. What was drawn was used elsewhere, so the goal still needs its whole
/// target by its due date: each draw lowers it by its amount on its day, and by evenly less
/// each day until the due date, when nothing is missing. It never falls as time passes, but on the
/// day of a draw. A draw made before `start_on` counts for nothing: what was set aside then was for
/// an earlier round of the goal, and this one started from 0.
#[must_use]
pub fn goal_set_aside(
    target_minor: i64,
    spent_minor: i64,
    draws: &[GoalDraw],
    start_on: Date,
    due_on: Date,
    at: Date,
) -> i64 {
    let need = goal_need(target_minor, spent_minor, start_on, due_on, at);
    let of_this_round = draws.iter().filter(|draw| draw.on >= start_on);
    let short = of_this_round.fold(0, |short: i64, draw| {
        short.saturating_add(still_short(draw, due_on, at))
    });
    need.saturating_sub(short).max(0)
}

/// How much of `draw` a goal due on `due_on` has yet to catch up at `at`: amount × days from `at` to
/// the due date / days from the draw to it, rounded down so that what the goal needs is never
/// understated. 0 before the draw, and from the due date on.
fn still_short(draw: &GoalDraw, due_on: Date, at: Date) -> i64 {
    if at < draw.on || at >= due_on {
        return 0;
    }
    let amount = draw.amount_minor.max(0);
    let catching_up = i128::from(days_between(draw.on, due_on));
    let left = i128::from(days_between(at, due_on));
    // The draw is no later than `at`, itself before the due date, so `left` is at most
    // `catching_up` and the share at most the amount: the fallback never runs.
    i64::try_from(i128::from(amount) * left / catching_up).unwrap_or(amount)
}

#[cfg(test)]
mod tests {
    use jiff::ToSpan;
    use jiff::civil::{Date, date};
    use proptest::prelude::Strategy;

    use super::{GoalDraw, goal_accrued, goal_need, goal_remaining, goal_set_aside};
    use crate::plan::MAX_PLAN_AMOUNT_MINOR;

    const START: Date = date(2027, 1, 1);

    /// `START` plus `n` days.
    fn day(n: i32) -> Date {
        START.checked_add(n.days()).unwrap()
    }

    #[test]
    fn accrual_rounds_half_even() {
        assert_eq!(
            goal_accrued(100, START, day(3), day(1)),
            33,
            "a third rounds down"
        );
        assert_eq!(
            goal_accrued(200, START, day(3), day(1)),
            67,
            "two thirds round up"
        );
        assert_eq!(
            goal_accrued(5, START, day(2), day(1)),
            2,
            "2.5 goes to even 2"
        );
        assert_eq!(
            goal_accrued(7, START, day(2), day(1)),
            4,
            "3.5 goes to even 4"
        );
    }

    #[test]
    fn accrual_clamps_before_start_and_after_due() {
        assert_eq!(
            goal_accrued(100, START, day(10), day(-1)),
            0,
            "before the start"
        );
        assert_eq!(goal_accrued(100, START, day(10), START), 0, "on the start");
        assert_eq!(goal_accrued(100, START, day(10), day(5)), 50, "halfway");
        assert_eq!(
            goal_accrued(100, START, day(10), day(10)),
            100,
            "on the due date"
        );
        assert_eq!(
            goal_accrued(100, START, day(10), day(11)),
            100,
            "after the due date"
        );
    }

    #[test]
    fn accrual_spans_a_leap_day() {
        let start = date(2028, 2, 28);
        let due = date(2028, 3, 1);
        assert_eq!(
            goal_accrued(100, start, due, date(2028, 2, 29)),
            50,
            "February 29 counts"
        );
    }

    #[test]
    fn accrual_with_no_period_does_not_divide_by_zero() {
        assert_eq!(
            goal_accrued(100, START, START, day(-1)),
            0,
            "before a same-day goal"
        );
        assert_eq!(
            goal_accrued(100, START, START, START),
            100,
            "on a same-day goal"
        );
        assert_eq!(
            goal_accrued(100, day(5), START, day(-1)),
            0,
            "before an inverted due date"
        );
        assert_eq!(
            goal_accrued(100, day(5), START, day(1)),
            100,
            "after an inverted due date"
        );
    }

    #[test]
    fn accrual_is_exact_where_a_float_would_not_be() {
        assert_eq!(
            goal_accrued(i64::MAX, START, day(2), day(1)),
            4_611_686_018_427_387_904,
            "half of i64::MAX rounds to even without overflow"
        );
        assert_eq!(
            goal_accrued(i64::MAX, START, day(84_000), day(83_999)),
            9_223_262_234_806_718_012,
            "the product passes i64 and stays exact"
        );
        assert_eq!(
            goal_accrued(MAX_PLAN_AMOUNT_MINOR, START, day(3), day(2)),
            666_666_666_666_667,
            "the largest plan amount"
        );
    }

    #[test]
    fn remaining_is_never_negative() {
        assert_eq!(goal_remaining(100, 0), 100, "nothing spent");
        assert_eq!(goal_remaining(100, 30), 70, "some spent");
        assert_eq!(goal_remaining(100, 100), 0, "all spent");
        assert_eq!(goal_remaining(100, 130), 0, "overspent");
        assert_eq!(
            goal_remaining(i64::MAX, i64::MAX),
            0,
            "extremes do not overflow"
        );
    }

    #[test]
    fn need_is_never_negative_or_above_remaining() {
        let due = day(10);
        assert_eq!(goal_need(100, 0, START, due, day(5)), 50, "accrued so far");
        assert_eq!(
            goal_need(100, 20, START, due, day(5)),
            30,
            "less what was spent"
        );
        assert_eq!(
            goal_need(100, 80, START, due, day(5)),
            0,
            "spent ahead of accrual"
        );
        assert_eq!(
            goal_need(100, 130, START, due, day(10)),
            0,
            "overspent at the due date"
        );
        assert_eq!(
            goal_need(100, 30, START, due, day(20)),
            70,
            "the remaining target at most"
        );
    }

    #[test]
    fn negative_spending_counts_as_none() {
        assert_eq!(
            goal_remaining(100, -50),
            100,
            "remaining never passes the target"
        );
        assert_eq!(goal_remaining(100, i64::MIN), 100, "even at the extreme");
        let due = day(10);
        assert_eq!(
            goal_need(100, -50, START, due, day(5)),
            50,
            "need stays the accrual"
        );
        assert_eq!(
            goal_need(100, -50, START, due, day(10)),
            100,
            "need never passes the target"
        );
        assert_eq!(
            goal_need(100, i64::MIN, START, due, day(5)),
            50,
            "even at the extreme"
        );
    }

    fn draw(on: i32, amount_minor: i64) -> GoalDraw {
        GoalDraw {
            on: day(on),
            amount_minor,
        }
    }

    /// 1,000 over 100 days, of which 90 were drawn on day 40: 60 days to catch up, 1.5 a day.
    #[test]
    fn a_goal_drawn_on_catches_up_by_its_due_date() {
        let at = |due, on| goal_set_aside(1_000, 0, &[draw(40, 90)], START, day(due), day(on));
        for (on, wanted, name) in [
            (39, 390, "the day before the draw"),
            (40, 310, "on the day it was drawn on"),
            (41, 322, "88.5 short rounds down to 88"),
            (70, 655, "halfway to the due date, half of it"),
            (99, 989, "the last 1.5 rounds down to 1"),
            (100, 1_000, "on the due date, the whole target"),
            (120, 1_000, "after it"),
        ] {
            assert_eq!(at(100, on), wanted, "{name}");
        }
        assert_eq!(at(160, 40), 160, "a later due date: 250 accrued, less 90");
        assert_eq!(at(160, 100), 580, "and 45 of the 90 still to catch up");
        assert_eq!(at(30, 40), 1_000, "due before the draw: nothing is missing");
    }

    #[test]
    fn a_goal_started_again_is_not_short_of_what_was_drawn_before() {
        let at = |start, on| goal_set_aside(1_000, 0, &[draw(40, 90)], day(start), day(200), on);
        assert_eq!(at(100, day(150)), 500, "started after the draw");
        // 90 x 50 / 160 rounds down to 28.
        assert_eq!(at(40, day(150)), 688 - 28, "started on the day of the draw");
    }

    #[test]
    fn draws_add_up_and_never_take_more_than_is_set_aside() {
        let draws = [draw(20, 80), draw(60, 100)];
        let at = |spent, on| goal_set_aside(1_000, spent, &draws, START, day(100), day(on));
        assert_eq!(at(0, 60), 460, "40 left of the first, 100 of the second");
        assert_eq!(at(200, 60), 260, "beside what was spent");
        assert_eq!(at(550, 60), 0, "spent too close to the draws");
    }

    fn target() -> impl Strategy<Value = i64> {
        1..=MAX_PLAN_AMOUNT_MINOR
    }

    /// Negative too: the floor at 0 is enforced here, not assumed of callers.
    fn spent() -> impl Strategy<Value = i64> {
        -MAX_PLAN_AMOUNT_MINOR..=MAX_PLAN_AMOUNT_MINOR
    }

    proptest::proptest! {
        #[test]
        fn accrual_is_the_nearest_integer_with_ties_to_even(
            target in target(),
            total in 1..84_000_i32,
            elapsed in 0..84_000_i32,
        ) {
            let elapsed = elapsed.min(total);
            let accrued = goal_accrued(target, START, day(total), day(elapsed));
            let exact = i128::from(target) * i128::from(elapsed);
            let total = i128::from(total);
            let twice_error = (2 * (i128::from(accrued) * total - exact)).abs();
            proptest::prop_assert!(twice_error <= total, "more than half a unit from exact");
            if twice_error == total {
                proptest::prop_assert_eq!(accrued % 2, 0, "a tie goes to the even neighbour");
            }
            proptest::prop_assert!((0..=target).contains(&accrued), "accrual leaves the target");
        }

        #[test]
        fn need_is_monotonic_in_time(
            target in target(),
            spent in spent(),
            total in 1..10_000_i32,
            first in -100..10_100_i32,
            step in 0..1_000_i32,
        ) {
            let due = day(total);
            let earlier = goal_need(target, spent, START, due, day(first));
            let later = goal_need(target, spent, START, due, day(first + step));
            proptest::prop_assert!(earlier <= later, "need fell as time passed");
        }

        /// Draws only lower it, by at most what was drawn, and from the last one on it climbs back
        /// to what it would be without them.
        #[test]
        fn draws_are_caught_up(
            target in target(),
            spent in spent(),
            total in 1..10_000_i32,
            drawn in proptest::collection::vec((-100..10_100_i32, target()), 0..4),
            after in 0..10_000_i32,
            step in 0..1_000_i32,
        ) {
            let due = day(total);
            let draws: Vec<GoalDraw> = drawn.iter().map(|&(on, minor)| draw(on, minor)).collect();
            let set_aside = |at| goal_set_aside(target, spent, &draws, START, due, at);
            let last = drawn.iter().map(|&(on, _)| on).max().unwrap_or_default();
            let at = day(last + after);
            let need = goal_need(target, spent, START, due, at);
            let most: i128 = drawn.iter().map(|&(_, minor)| i128::from(minor)).sum();
            proptest::prop_assert!((0..=need).contains(&set_aside(at)), "out of bounds");
            let missing = i128::from(need - set_aside(at));
            proptest::prop_assert!(missing <= most, "more missing than was drawn");
            proptest::prop_assert!(set_aside(at) <= set_aside(day(last + after + step)), "it fell");
            proptest::prop_assert_eq!(
                set_aside(due),
                goal_need(target, spent, START, due, due),
                "still short on its due date"
            );
        }

        #[test]
        fn need_stays_between_zero_and_remaining(
            target in target(),
            spent in spent(),
            total in 1..10_000_i32,
            at in -100..10_100_i32,
        ) {
            let need = goal_need(target, spent, START, day(total), day(at));
            proptest::prop_assert!(need >= 0, "negative need");
            let remaining = goal_remaining(target, spent);
            proptest::prop_assert!(need <= remaining, "need above remaining");
            proptest::prop_assert!(remaining <= target, "remaining above the target");
        }
    }
}
