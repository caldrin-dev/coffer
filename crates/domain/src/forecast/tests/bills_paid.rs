//! What the bills of a month take of its spending, and leave its budgets, the same answer the
//! forecast gives. Worked by hand from the dates and amounts here.

use std::collections::BTreeMap;

use jiff::civil::{Date, date};
use proptest::{prop_assert_eq, proptest};

use super::properties::input;
use super::{AS_OF, budget, household, monthly, one_off, paid_on, usd};
use crate::forecast::reduction::{is_stored_budget, pool_key};
use crate::forecast::{
    ForecastInput, ItemInput, MonthsInput, RefundsUndo, SpentTransaction, TakenByBills,
    compute_forecast, record_months,
};
use crate::ids::CategoryId;
use crate::money::Currency;
use crate::plan::{CalendarMonth, SettlementKind};

mod settled_once;

fn month(of: Date) -> CalendarMonth {
    CalendarMonth::of(of).unwrap()
}

/// What the bills of `forecast`'s month take of its spending, read as today's month.
pub(super) fn taken_this_month(forecast: &ForecastInput) -> Vec<TakenByBills> {
    let this_month = month(forecast.as_of);
    record_months(MonthsInput {
        today: forecast.as_of,
        from: this_month,
        through: this_month,
        items: forecast.items.clone(),
        spent_transactions: forecast.spent_transactions.clone(),
        refunds: RefundsUndo::ItsMonth,
        this_month: Some(forecast.clone()),
    })
    .unwrap()
    .taken_by_bills()
    .unwrap()
}

/// What bills take in the month of each of `days`, in order, as a report over those months on
/// `today` reads them, from `items` and all of `rows`, one category's, with history since before
/// the first look-back.
fn taken_in(
    today: Date,
    days: &[Date],
    items: &[ItemInput],
    rows: &[SpentTransaction],
) -> Vec<i64> {
    let through = *days.last().unwrap();
    let spent: i64 = rows
        .iter()
        .filter(|row| month(row.posted_on) == month(today))
        .map(|row| row.spent_minor)
        .sum();
    let spent = rows
        .first()
        .map(|row| super::spent(row.category, spent))
        .into_iter()
        .collect();
    let seen_since = Some(date(2020, 1, 1));
    let taken = record_months(MonthsInput {
        today,
        from: month(days[0]),
        through: month(through),
        items: items.to_vec(),
        spent_transactions: rows.to_vec(),
        refunds: RefundsUndo::AnyMonthThrough(through.last_of_month()),
        this_month: Some(ForecastInput::to_match_bills(
            today,
            items.to_vec(),
            spent,
            rows.to_vec(),
            seen_since,
            Vec::new(),
        )),
    })
    .unwrap()
    .taken_by_bills()
    .unwrap();
    days.iter()
        .map(|&day| {
            taken
                .iter()
                .filter(|taken| taken.month == month(day))
                .map(|taken| taken.amount.minor_units)
                .sum()
        })
        .collect()
}

/// November holds 1,080 late for October's rent of the 28th, November's own 1,000 and 40 of food:
/// the bills take 2,080. The 1,000 posted in October is October's, whichever bill it paid.
#[test]
fn a_month_gives_the_payments_posted_in_it() {
    let home = CategoryId::new();
    let items = [
        monthly("Rent", usd(1_000), date(2026, 9, 28), home),
        budget(monthly("Food", usd(300), date(2026, 9, 1), home)),
    ];
    let rows = [
        paid_on(home, usd(1_000), date(2026, 10, 2)),
        paid_on(home, usd(1_080), date(2026, 11, 3)),
        paid_on(home, usd(40), date(2026, 11, 4)),
        paid_on(home, usd(1_000), date(2026, 11, 28)),
    ];
    let days = [date(2026, 10, 31), date(2026, 11, 30)];
    for today in [days[1], date(2026, 12, 15)] {
        let taken = taken_in(today, &days, &items, &rows);
        assert_eq!(taken, [1_000, 2_080], "{today}");
    }
}

/// October's rent of the 28th was never paid. The payment of 2 December is nearest November's, so
/// that of 21 November paid nothing: it stays November's budget's, and no December payment makes
/// October look paid.
#[test]
fn a_later_payment_hides_no_missed_bill() {
    let home = CategoryId::new();
    let items = [
        monthly("Rent", usd(1_000), date(2026, 10, 28), home),
        budget(monthly("Food", usd(300), date(2026, 9, 1), home)),
    ];
    let rows = [
        paid_on(home, usd(1_000), date(2026, 11, 21)),
        paid_on(home, usd(1_000), date(2026, 12, 2)),
    ];
    let days = [date(2026, 10, 31), date(2026, 11, 30), date(2026, 12, 31)];
    let taken = taken_in(date(2027, 1, 15), &days, &items, &rows);
    assert_eq!(taken, [0, 0, 1_000]);
}

/// 105 may be the bill of 100 or the budget's. While November runs it counts for 100, the careful
/// answer; once it is over it is on one of the two whole, the budget's.
#[test]
fn a_payment_that_might_be_the_budgets_is_its_own_once_the_month_is_over() {
    let home = CategoryId::new();
    let items = [
        monthly("Bill", usd(100), date(2026, 11, 5), home),
        budget(monthly("Upkeep", usd(500), date(2026, 11, 20), home)),
    ];
    let rows = [paid_on(home, usd(105), date(2026, 11, 5))];
    for (today, expected) in [(AS_OF, 5), (date(2026, 12, 15), 0)] {
        let taken = taken_in(today, &[AS_OF], &items, &rows);
        assert_eq!(taken, [expected], "{today}");
    }
}

/// What spending took off a budget of 500, on the 20th, in the forecast as of the 15th, and what
/// the bills of the 5th leave it of the month's spending: the rollover's figure.
fn both_answers(
    bills: &[i64],
    settled: Option<SettlementKind>,
    posted: &[(i64, Date)],
) -> (i64, i64) {
    let home = CategoryId::new();
    let mut items: Vec<ItemInput> = bills
        .iter()
        .map(|&minor| ItemInput {
            settled: settled
                .map(|kind| (month(AS_OF), kind))
                .into_iter()
                .collect(),
            ..monthly("Bill", usd(minor), date(2026, 11, 5), home)
        })
        .collect();
    items.push(budget(monthly(
        "Upkeep",
        usd(500),
        date(2026, 11, 20),
        home,
    )));
    let rows: Vec<SpentTransaction> = posted
        .iter()
        .map(|&(minor, on)| paid_on(home, usd(minor), on))
        .collect();
    let spent: i64 = posted.iter().map(|&(minor, _)| minor).sum();
    let forecast = compute_forecast(&ForecastInput {
        items: items.clone(),
        category_spent: vec![super::spent(home, spent)],
        spent_transactions: rows.clone(),
        ..household()
    })
    .unwrap();
    let taken: i64 = taken_in(AS_OF, &[AS_OF], &items, &rows).iter().sum();
    let reduced_by = super::line(&forecast, "Upkeep").reduced_by.minor_units;
    (reduced_by, spent - taken)
}

#[test]
fn a_budget_is_left_the_same_as_in_the_forecast() {
    let paid = Some(SettlementKind::Paid);
    let skipped = Some(SettlementKind::Skipped);
    let on = |day| date(2026, 11, day);
    for (name, bills, settled, posted, expected) in [
        (
            "paid",
            &[1_000][..],
            None,
            &[(1_050, on(5)), (40, on(6))][..],
            40,
        ),
        ("unclear, over the bill", &[450], None, &[(480, on(5))], 450),
        ("unclear, a bill of 100", &[100], None, &[(105, on(5))], 100),
        (
            "unclear, under the bill",
            &[450],
            None,
            &[(430, on(5))],
            430,
        ),
        (
            "settled, fits",
            &[450],
            paid,
            &[(480, on(5)), (40, on(6))],
            40,
        ),
        (
            "settled, in parts",
            &[100],
            paid,
            &[(50, on(5)), (50, on(6))],
            0,
        ),
        ("settled, past 10%", &[200], paid, &[(230, on(5))], 30),
        ("settled, too little", &[100], paid, &[(60, on(5))], 0),
        (
            "skipped",
            &[100],
            skipped,
            &[(100, on(5)), (40, on(6))],
            140,
        ),
        (
            "two bills, both paid",
            &[100, 200],
            None,
            &[(200, on(5)), (100, on(5)), (40, on(6))],
            40,
        ),
        (
            "two bills, one paid",
            &[100, 200],
            None,
            &[(200, on(5)), (40, on(6))],
            40,
        ),
        (
            "two settled, one payment",
            &[100, 200],
            paid,
            &[(200, on(5)), (140, on(6))],
            40,
        ),
        // Settling the first sends its payment to the second, which then needs nothing.
        (
            "two settled, too little",
            &[100, 105],
            paid,
            &[(105, on(5))],
            0,
        ),
    ] {
        assert_eq!(
            both_answers(bills, settled, posted),
            (expected, expected),
            "{name}"
        );
    }
}

/// A bill settled as paid, that nothing fits, claims its amount once, from its own month. While
/// November runs, the forecast still looks there for the 40 that October didn't hold.
#[test]
fn a_settled_bill_claims_its_amount_once() {
    let home = CategoryId::new();
    let days = [date(2026, 10, 31), date(2026, 11, 30)];
    for (name, bill_on, posted, november_runs, november_over) in [
        (
            "October's, where October had 60",
            date(2026, 10, 5),
            [(60, date(2026, 10, 12)), (70, date(2026, 11, 3))],
            [60, 40],
            [60, 0],
        ),
        (
            "November's, with 70 spent in October",
            date(2026, 11, 3),
            [(70, date(2026, 10, 12)), (80, date(2026, 11, 9))],
            [0, 80],
            [0, 80],
        ),
    ] {
        let mut bill = one_off("Bill", usd(100), bill_on, home);
        bill.settled.insert(month(bill_on), SettlementKind::Paid);
        let items = [
            bill,
            budget(monthly("Upkeep", usd(500), date(2026, 9, 20), home)),
        ];
        let rows = posted.map(|(minor, on)| paid_on(home, usd(minor), on));
        for (today, expected) in [
            (days[1], november_runs),
            (date(2026, 12, 15), november_over),
        ] {
            let together = taken_in(today, &days, &items, &rows);
            assert_eq!(together, expected, "{name}, on {today}");
            let each = days.map(|day| taken_in(today, &[day], &items, &rows)[0]);
            assert_eq!(each, expected, "{name}, on {today}, a month at a time");
        }
    }
}

/// A refund beyond the month's spending gives the budget money back, and a settled bill, with
/// nothing there to claim, takes none of it.
#[test]
fn a_settled_bill_claims_nothing_from_a_month_of_refunds() {
    let home = CategoryId::new();
    let mut bill = one_off("Bill", usd(100), date(2026, 11, 5), home);
    bill.settled.insert(month(AS_OF), SettlementKind::Paid);
    let rows = [paid_on(home, usd(-30), date(2026, 11, 6))];
    for today in [AS_OF, date(2026, 12, 15)] {
        let taken = taken_in(today, &[AS_OF], std::slice::from_ref(&bill), &rows);
        assert_eq!(taken, [0], "{today}");
    }
}

proptest! {
    /// What spending takes off a category's budgets is what the bills leave of it, up to what
    /// those budgets plan.
    #[test]
    fn it_leaves_budgets_what_the_forecast_does(generated in input()) {
        let input = ForecastInput { today: generated.as_of, ..generated };
        let forecast = compute_forecast(&input).unwrap();
        let taken = taken_this_month(&input);
        let mut spent: BTreeMap<(CategoryId, Currency), i64> = BTreeMap::new();
        for row in &input.category_spent {
            *spent.entry((row.category, row.currency)).or_default() += row.spent_minor;
        }

        for (&(category, currency), &spent) in &spent {
            let in_pool = |item: &&ItemInput| {
                pool_key(item) == Some((category, currency)) && is_stored_budget(item)
            };
            let taken: i64 = taken
                .iter()
                .filter(|row| (row.category, row.amount.currency) == (category, currency))
                .map(|row| row.amount.minor_units)
                .sum();
            let (mut planned, mut reduced_by) = (0, 0);
            for item in input.items.iter().filter(in_pool) {
                let held = item.occurrences_in(month(input.as_of)).len();
                planned += item.amount.minor_units * i64::try_from(held).unwrap();
                reduced_by += forecast
                    .items
                    .iter()
                    .find(|line| line.source == item.source)
                    .map_or(0, |line| line.reduced_by.minor_units);
            }
            prop_assert_eq!(reduced_by, (spent - taken).clamp(0, planned));
        }
    }
}
