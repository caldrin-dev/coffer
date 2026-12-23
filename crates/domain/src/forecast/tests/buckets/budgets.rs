//! What uses a budget up, the period of one that repeats less often than monthly, and its pace.

use jiff::civil::{Date, date};

use super::super::{budget, every, monthly, one_off, paid_on, usd};
use super::{
    LAST_OF_OCTOBER, TODAY, figures, food_budget, gathered, month, named, on, quarterly, this_month,
};
use crate::forecast::{BucketKind, BucketPeriod, ItemInput, Pace, compute_buckets, long_budgets};
use crate::ids::CategoryId;
use crate::plan::{IntervalUnit, MonthSpan, PlanSchedule, PlanSpending};

#[test]
fn a_budget_over_shows_its_excess() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![food_budget(400, food)],
        &[paid_on(food, usd(464), date(2026, 11, 7))],
    );
    assert_eq!(figures(&answer, "Groceries"), [400, 464, 0, 64]);
    assert_eq!(named(&answer, "Groceries").kind, BucketKind::Budget);
}

/// The month gave back more than it spent: nothing was spent, and no more than the plan is left.
#[test]
fn a_month_of_refunds_spends_nothing() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![food_budget(400, food)],
        &[paid_on(food, usd(-50), date(2026, 11, 7))],
    );
    assert_eq!(figures(&answer, "Groceries"), [400, 0, 400, 0]);
}

/// 350 spent on plans of 100 on the 1st and 200 on the 5th, given in the other order.
#[test]
fn two_budgets_in_one_category_give_the_excess_to_the_last() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![
            budget(monthly("Later", usd(200), date(2026, 1, 5), food)),
            budget(monthly("Earlier", usd(100), date(2026, 1, 1), food)),
        ],
        &[paid_on(food, usd(350), date(2026, 11, 7))],
    );
    assert_eq!(figures(&answer, "Earlier"), [100, 100, 0, 0]);
    assert_eq!(figures(&answer, "Later"), [200, 250, 0, 50]);
}

/// Dated 15 September, so September to November, from the 1st: 40, 60 and 50. August's isn't in
/// it, and October's rent, in the same category, is the rent's.
#[test]
fn a_quarterly_budget_has_its_period_and_no_pace() {
    let shared = CategoryId::new();
    let rows = [
        paid_on(shared, usd(500), date(2026, 8, 20)),
        paid_on(shared, usd(40), date(2026, 9, 5)),
        paid_on(shared, usd(1_000), date(2026, 10, 5)),
        paid_on(shared, usd(60), date(2026, 10, 20)),
        paid_on(shared, usd(50), date(2026, 11, 3)),
    ];
    let items = vec![
        quarterly(date(2026, 9, 15), shared),
        one_off("Rent", usd(1_000), date(2026, 10, 5), shared),
    ];
    let answer = this_month(items.clone(), &rows);
    assert_eq!(figures(&answer, "Clothes"), [300, 150, 150, 0]);
    let clothes = named(&answer, "Clothes");
    assert_eq!(
        clothes.period,
        Some(BucketPeriod {
            from: date(2026, 9, 1),
            until_exclusive: date(2026, 12, 1),
        })
    );
    assert_eq!(clothes.pace, None);

    let october = on(LAST_OF_OCTOBER, items, &rows);
    assert_eq!(
        figures(&october, "Clothes"),
        [300, 100, 200, 0],
        "in October, November had spent nothing yet"
    );
}

/// The month its period starts in, a quarterly budget has left what free money still needs for it,
/// even dated after today.
#[test]
fn a_quarterly_budget_starting_this_month_agrees_with_free_money() {
    let clothes = CategoryId::new();
    let input = gathered(
        TODAY,
        vec![quarterly(date(2026, 11, 20), clothes)],
        &[paid_on(clothes, usd(100), date(2026, 11, 5))],
    );
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(figures(&answer, "Clothes"), [300, 100, 200, 0]);
    let free = input.free_money.unwrap();
    assert_eq!(free.currencies[0].still_need.flexible, usd(200));
}

/// Which budgets have a period of their own, and which months it holds, in November 2026.
#[test]
fn a_long_budgets_period_is_from_its_latest_occurrence_to_the_next() {
    let period = |from: Date, until_exclusive: Date| {
        Some(BucketPeriod {
            from,
            until_exclusive,
        })
    };
    let ended = |on: Date| PlanSchedule::Recurring {
        every: 3,
        unit: IntervalUnit::Months,
        anchor_on: date(2026, 10, 1),
        end_on: Some(on),
    };
    for (name, schedule, expected) in [
        (
            "yearly",
            every(1, IntervalUnit::Years, date(2024, 2, 29)),
            period(date(2026, 2, 1), date(2027, 2, 1)),
        ),
        (
            "two months from a month's end",
            every(2, IntervalUnit::Months, date(2025, 12, 31)),
            period(date(2026, 10, 1), date(2026, 12, 1)),
        ),
        (
            "five weeks",
            every(5, IntervalUnit::Weeks, date(2026, 11, 20)),
            period(date(2026, 11, 1), date(2026, 12, 1)),
        ),
        (
            "ninety days",
            every(90, IntervalUnit::Days, date(2026, 9, 10)),
            period(date(2026, 9, 1), date(2026, 12, 1)),
        ),
        ("four weeks", every(4, IntervalUnit::Weeks, TODAY), None),
        (
            "thirty-one days",
            every(31, IntervalUnit::Days, TODAY),
            None,
        ),
        ("a month", every(1, IntervalUnit::Months, TODAY), None),
        (
            "not started",
            every(3, IntervalUnit::Months, date(2026, 12, 1)),
            None,
        ),
        (
            "ended this month",
            ended(date(2026, 11, 1)),
            period(date(2026, 10, 1), date(2027, 1, 1)),
        ),
        ("ended last month", ended(LAST_OF_OCTOBER), None),
    ] {
        let item = ItemInput {
            schedule,
            ..food_budget(100, CategoryId::new())
        };
        let found = long_budgets(&[item], month(TODAY)).unwrap();
        assert_eq!(found.first().map(|long| long.period), expected, "{name}");
    }
    let bill = ItemInput {
        spending: Some(PlanSpending::Bill),
        ..quarterly(date(2026, 9, 1), CategoryId::new())
    };
    assert_eq!(long_budgets(&[bill], month(TODAY)), Ok(Vec::new()));
}

/// A quarterly budget raised from November keeps the period that began in September, at the
/// amount in force in November.
#[test]
fn a_period_older_than_the_values_in_force_is_kept() {
    let clothes = ItemInput {
        in_force: MonthSpan {
            from: Some(month(TODAY)),
            until: None,
        },
        ..quarterly(date(2026, 9, 1), CategoryId::new())
    };
    let answer = this_month(vec![clothes], &[]);
    assert_eq!(figures(&answer, "Clothes"), [300, 0, 300, 0]);
}

/// Five Mondays at 100, and a pace over the month.
#[test]
fn a_weekly_budget_has_a_pace() {
    let food = CategoryId::new();
    let mut weekly = food_budget(100, food);
    weekly.schedule = every(1, IntervalUnit::Weeks, date(2026, 11, 2));
    let answer = this_month(vec![weekly], &[paid_on(food, usd(100), date(2026, 11, 7))]);
    assert_eq!(figures(&answer, "Groceries"), [500, 100, 400, 0]);
    let bucket = named(&answer, "Groceries");
    assert_eq!(bucket.period, None);
    assert_eq!(
        bucket.pace,
        Some(Pace {
            elapsed_permille: 333,
            spent_permille: 200,
            ahead: false,
        })
    );
}

/// The 10th of 30 days, 150 of 300 spent.
#[test]
fn pace_is_in_permille() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![food_budget(300, food)],
        &[paid_on(food, usd(150), date(2026, 11, 7))],
    );
    assert_eq!(
        named(&answer, "Groceries").pace,
        Some(Pace {
            elapsed_permille: 333,
            spent_permille: 500,
            ahead: true,
        })
    );
}

/// 2.5 and 3.5 thousandths go to the even one, and a share too large to write is the largest.
#[test]
fn a_pace_rounds_half_even_and_never_overflows() {
    for (planned, minor, expected) in [
        (2_000, 5, 2),
        (2_000, 7, 4),
        (1, 9_000_000_000_000, u32::MAX),
    ] {
        let food = CategoryId::new();
        let answer = this_month(
            vec![food_budget(planned, food)],
            &[paid_on(food, usd(minor), date(2026, 11, 7))],
        );
        let pace = named(&answer, "Groceries").pace.unwrap();
        assert_eq!(pace.spent_permille, expected, "{minor} of {planned}");
    }
}
