//! Budgets of one category that repeat monthly and less often: each purchase counts on one.

use jiff::civil::{Date, date};

use super::super::{budget, every, monthly, one_off, paid_on, usd};
use super::{
    LAST_OF_OCTOBER, TODAY, figures, food_budget, gathered, month, on, period_months, quarterly,
    this_month,
};
use crate::forecast::{
    Buckets, ForecastError, ItemInput, PeriodSpent, SpentTransaction, compute_buckets,
    long_budgets_spent,
};
use crate::ids::CategoryId;
use crate::plan::{IntervalUnit, MonthSpan, SettlementKind};

const SEP_15: Date = date(2026, 9, 15);

fn spent(shared: CategoryId, posted: &[(i64, Date)]) -> Vec<SpentTransaction> {
    posted
        .iter()
        .map(|&(minor, day)| paid_on(shared, usd(minor), day))
        .collect()
}

fn total_spent(answer: &Buckets) -> i64 {
    answer.totals[0].spent.minor_units
}

/// 400 a month of groceries, and 300 of clothes from September to November. What each month spent,
/// and November's planned, spent, left and over.
#[test]
fn a_quarterly_budget_has_what_is_past_the_monthly_one() {
    for (name, [september, october, november], groceries, clothes) in [
        (
            "under",
            [350, 390, 200],
            [400, 200, 200, 0],
            [300, 0, 300, 0],
        ),
        ("at", [400, 400, 400], [400, 400, 0, 0], [300, 0, 300, 0]),
        // 50, 20 and 30 past it.
        (
            "over",
            [450, 420, 430],
            [400, 400, 0, 0],
            [300, 100, 200, 0],
        ),
        // 200, 150 and 100 past it.
        (
            "over both",
            [600, 550, 500],
            [400, 400, 0, 0],
            [300, 450, 0, 150],
        ),
        // October's 300 left are October's, and don't hide September's 50.
        (
            "over, then under",
            [450, 100, 200],
            [400, 200, 200, 0],
            [300, 50, 250, 0],
        ),
    ] {
        let shared = CategoryId::new();
        let items = vec![quarterly(SEP_15, shared), food_budget(400, shared)];
        let rows = spent(
            shared,
            &[
                (september, date(2026, 9, 7)),
                (october, date(2026, 10, 7)),
                (november, date(2026, 11, 7)),
            ],
        );
        let answer = this_month(items.clone(), &rows);
        assert_eq!(figures(&answer, "Groceries"), groceries, "{name}");
        assert_eq!(figures(&answer, "Clothes"), clothes, "{name}");
        assert_eq!(total_spent(&answer), groceries[1] + clothes[1], "{name}");

        // Three months of groceries and the period of clothes hold every purchase once.
        let earlier: i64 = [date(2026, 9, 30), LAST_OF_OCTOBER]
            .map(|day| figures(&on(day, items.clone(), &rows), "Groceries")[1])
            .iter()
            .sum();
        assert_eq!(
            earlier + total_spent(&answer),
            september + october + november,
            "{name}"
        );
    }
}

/// The month its period starts in, the quarterly budget is dated first, and the forecast uses it
/// up first. The buckets fill the monthly one first, and have the same left in all.
#[test]
fn the_monthly_budget_fills_first_whatever_the_dates() {
    let shared = CategoryId::new();
    let items = vec![
        quarterly(date(2026, 11, 1), shared),
        budget(monthly("Groceries", usd(400), date(2026, 11, 5), shared)),
    ];
    let input = gathered(TODAY, items, &spent(shared, &[(350, date(2026, 11, 7))]));
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(figures(&answer, "Groceries"), [400, 350, 50, 0]);
    assert_eq!(figures(&answer, "Clothes"), [300, 0, 300, 0]);
    let need = input.free_money.unwrap().currencies[0].still_need.flexible;
    assert_eq!((answer.totals[0].left, need), (usd(350), usd(350)));
}

/// Shoes are dated the 5th and clothes the 15th, so shoes are used up first and clothes carry the
/// excess. A refund undoes what the last one spent first.
#[test]
fn two_quarterly_budgets_fill_in_date_order() {
    let shared = CategoryId::new();
    let shoes = ItemInput {
        name: "Shoes".to_owned(),
        amount: usd(200),
        ..quarterly(date(2026, 9, 5), shared)
    };
    let items = vec![quarterly(SEP_15, shared), shoes];
    let start = [(150, date(2026, 9, 7)), (100, date(2026, 10, 7))];
    for (november, shoes, clothes) in [
        (300, [200, 200, 0, 0], [300, 350, 0, 50]),
        (-100, [200, 150, 50, 0], [300, 0, 300, 0]),
    ] {
        let posted = [start[0], start[1], (november, date(2026, 11, 7))];
        let answer = this_month(items.clone(), &spent(shared, &posted));
        assert_eq!(figures(&answer, "Shoes"), shoes);
        assert_eq!(figures(&answer, "Clothes"), clothes);
        assert_eq!(total_spent(&answer), 250 + november);
    }
}

/// 500 a year from February, and 300 a quarter from January. February's 400 filled the quarter
/// begun in January, and 100 of the year. October's 450 fill the year's last 400, then the quarter
/// begun in October.
#[test]
fn a_past_quarter_keeps_its_share_of_the_year() {
    let shared = CategoryId::new();
    let yearly = budget(ItemInput {
        schedule: every(1, IntervalUnit::Years, date(2026, 2, 10)),
        ..monthly("Gifts", usd(500), date(2026, 2, 10), shared)
    });
    let rows = spent(
        shared,
        &[(400, date(2026, 2, 12)), (450, date(2026, 10, 20))],
    );
    let answer = this_month(vec![yearly, quarterly(date(2026, 1, 15), shared)], &rows);
    assert_eq!(figures(&answer, "Gifts"), [500, 500, 0, 0]);
    assert_eq!(figures(&answer, "Clothes"), [300, 50, 250, 0]);
}

/// October's 1,450 are the rent's 1,000, 400 of groceries and 50 of clothes. November adds 20.
#[test]
fn a_bill_in_the_category_is_on_neither_budget() {
    let shared = CategoryId::new();
    let items = vec![
        quarterly(SEP_15, shared),
        food_budget(400, shared),
        one_off("Rent", usd(1_000), date(2026, 10, 5), shared),
    ];
    let rows = spent(
        shared,
        &[
            (100, date(2026, 9, 7)),
            (1_000, date(2026, 10, 5)),
            (450, date(2026, 10, 7)),
            (420, date(2026, 11, 7)),
        ],
    );
    let october = on(LAST_OF_OCTOBER, items.clone(), &rows);
    assert_eq!(figures(&october, "Rent"), [1_000, 1_000, 0, 0]);
    assert_eq!(figures(&october, "Groceries"), [400, 400, 0, 0]);
    assert_eq!(figures(&october, "Clothes"), [300, 50, 250, 0]);
    assert_eq!(total_spent(&october), 1_450);
    let november = this_month(items, &rows);
    assert_eq!(figures(&november, "Clothes"), [300, 70, 230, 0]);
}

/// October's bill was charged to October's 150, and its payment of 3 November found after: 250
/// spent, less the 100 of one bill.
#[test]
fn a_settled_bill_comes_off_a_period_once() {
    let shared = CategoryId::new();
    let mut settled = one_off("Late", usd(100), date(2026, 10, 5), shared);
    settled
        .settled
        .insert(month(LAST_OF_OCTOBER), SettlementKind::Paid);
    let items = vec![
        one_off("Early", usd(100), date(2026, 9, 5), shared),
        settled,
        quarterly(SEP_15, shared),
    ];
    let rows = spent(
        shared,
        &[
            (80, date(2026, 10, 12)),
            (70, date(2026, 10, 13)),
            (100, date(2026, 11, 3)),
        ],
    );
    assert_eq!(
        figures(&this_month(items, &rows), "Clothes"),
        [300, 150, 150, 0]
    );
}

/// Groceries were 300 until October raised them to 400: 50 past them in September, none in
/// October and 10 in November. The forecast's own input no longer needs to hold the 300.
#[test]
fn each_month_fills_the_amount_in_force_then() {
    let shared = CategoryId::new();
    let raised_from = Some(month(LAST_OF_OCTOBER));
    let first = ItemInput {
        in_force: MonthSpan {
            from: None,
            until: raised_from,
        },
        ..food_budget(300, shared)
    };
    let raised = ItemInput {
        amount: usd(400),
        in_force: MonthSpan {
            from: raised_from,
            until: None,
        },
        ..first.clone()
    };
    let clothes = quarterly(SEP_15, shared);
    let rows = spent(
        shared,
        &[
            (350, date(2026, 9, 7)),
            (380, date(2026, 10, 7)),
            (410, date(2026, 11, 7)),
        ],
    );
    let input = gathered(TODAY, vec![first, raised.clone(), clothes.clone()], &rows);
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(figures(&answer, "Groceries"), [400, 400, 0, 0]);
    assert_eq!(figures(&answer, "Clothes"), [300, 60, 240, 0]);
    assert_eq!(
        long_budgets_spent(
            &[raised, clothes],
            month(TODAY),
            period_months(&input.forecast, &rows)
        ),
        Ok(input.long_period_spent)
    );
}

/// Alone in its category, a refund counts whichever month it comes in: 100, less 130, and 50.
#[test]
fn a_refund_counts_over_the_whole_period() {
    let shared = CategoryId::new();
    let rows = spent(
        shared,
        &[
            (100, date(2026, 9, 7)),
            (-130, date(2026, 10, 7)),
            (50, date(2026, 11, 7)),
        ],
    );
    let answer = this_month(vec![quarterly(SEP_15, shared)], &rows);
    assert_eq!(figures(&answer, "Clothes"), [300, 20, 280, 0]);
}

/// A month missing at either end or in the middle, twice, or read before its last day: refused.
#[test]
fn a_period_with_a_month_missing_is_refused() {
    let shared = CategoryId::new();
    let rows = spent(shared, &[(100, date(2026, 9, 7))]);
    let input = gathered(TODAY, vec![quarterly(SEP_15, shared)], &rows);
    let items = &input.forecast.items;
    let months = period_months(&input.forecast, &rows);
    let answer = |picked: &[usize]| {
        let picked: Vec<_> = picked.iter().map(|&at| months[at].clone()).collect();
        long_budgets_spent(items, month(TODAY), picked)
    };
    let refused = Err(ForecastError::IncompleteInput);
    for picked in [&[][..], &[0, 1], &[1, 2], &[0, 2], &[0, 1, 1, 2]] {
        assert_eq!(answer(picked), refused, "{picked:?}");
    }
    let mut early = months.clone();
    early[0].as_of = date(2026, 9, 29);
    assert_eq!(long_budgets_spent(items, month(TODAY), early), refused);
    let [PeriodSpent { spent_minor, .. }] = answer(&[0, 1, 2]).unwrap()[..] else {
        panic!("expected one budget");
    };
    assert_eq!(spent_minor, 100);
}
