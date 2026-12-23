//! Where planned income may still count twice, and says so: a deposit more than a week early, and
//! which of two incomes a larger deposit is.

use jiff::ToSpan;
use jiff::civil::{Date, date};

use super::{FRIDAY, MONDAY, PAY, due_soon, earning, pay_on, received, still_added, weekly};
use crate::forecast::tests::{cash, every_month, inflow, stored, usd};
use crate::forecast::{
    AccountInput, Caution, ForecastInput, ForecastStatus, ItemInput, ReceivedTransaction,
    compute_forecast,
};
use crate::ids::CategoryId;

fn after(day: Date, days: i64) -> Date {
    day.checked_add(days.days()).unwrap()
}

fn monthly_pay(category: CategoryId, amount: i64, anchor_on: Date) -> ItemInput {
    ItemInput {
        category: Some(category),
        ..inflow(stored("Salary", usd(amount), every_month(anchor_on)))
    }
}

/// The income `input`'s forecast says may already have arrived, which the projection says too.
fn said(case: &str, input: &ForecastInput) -> Vec<Caution> {
    still_added(case, input).1
}

/// December's salary, planned for the 31st and paid on the 22nd, and a tax refund expected on 31
/// March and paid on the 5th: each still counts, and is said on every day until its own week.
#[test]
fn pay_more_than_a_week_early_is_said() {
    let (pay, tax) = (CategoryId::new(), CategoryId::new());
    let salary = monthly_pay(pay, PAY, date(2026, 1, 31));
    let salary_rows = vec![
        received(pay, usd(PAY), date(2026, 11, 30)),
        received(pay, usd(PAY), date(2026, 12, 22)),
    ];
    let refund = inflow(pay_on(tax, 250_000, date(2027, 3, 31)));
    let refund_rows = vec![received(tax, usd(250_000), date(2027, 3, 5))];
    let cases = [
        (
            "December, the day paid",
            &salary,
            &salary_rows,
            date(2026, 12, 22),
            date(2026, 12, 31),
        ),
        (
            "December, the next day",
            &salary,
            &salary_rows,
            date(2026, 12, 23),
            date(2026, 12, 31),
        ),
        (
            "December, its own week",
            &salary,
            &salary_rows,
            date(2026, 12, 24),
            date(2026, 12, 31),
        ),
        (
            "refund, the day paid",
            &refund,
            &refund_rows,
            date(2027, 3, 5),
            date(2027, 3, 31),
        ),
        (
            "refund, later",
            &refund,
            &refund_rows,
            date(2027, 3, 23),
            date(2027, 3, 31),
        ),
    ];
    for (case, item, rows, today, on) in cases {
        let input = earning(today, vec![item.clone()], rows.clone());
        assert_eq!(said(case, &input), vec![due_soon(item, on)], "{case}");
        let forecast = compute_forecast(&input).unwrap();
        assert_eq!(forecast.status, ForecastStatus::Provisional, "{case}");
        let without = earning(today, vec![item.clone()], Vec::new());
        let (counted, _) = still_added(case, &input);
        let (planned, _) = still_added(case, &without);
        assert_eq!(counted, planned, "{case}: nothing is dropped");
    }
}

/// Which deposits put a date more than a week away in doubt, asked on 5 March.
#[test]
fn only_an_unused_deposit_that_fits_and_is_near_enough_says_so() {
    let (pay, other) = (CategoryId::new(), CategoryId::new());
    let today = date(2027, 3, 5);
    let on = |days| after(today, days);
    let monthly = |days| monthly_pay(pay, PAY, on(days));
    let once = |days| pay_on(pay, PAY, on(days));
    let came = |minor, day| received(pay, usd(minor), day);
    let cases = [
        (
            "14 days before recurring pay",
            monthly(14),
            came(PAY, today),
            true,
        ),
        (
            "15 days before recurring pay",
            monthly(15),
            came(PAY, today),
            false,
        ),
        ("60 days before a one-off", once(60), came(PAY, today), true),
        (
            "a one-off past the horizon",
            once(200),
            came(PAY, today),
            false,
        ),
        ("10% less", once(26), came(360_000, today), true),
        ("more than 10% less", once(26), came(359_999, today), false),
        (
            "another category",
            once(26),
            received(other, usd(PAY), today),
            false,
        ),
    ];
    for (case, item, row, doubted) in cases {
        let due = item.occurrences(today, on(300))[0];
        let expected = if doubted {
            vec![due_soon(&item, due)]
        } else {
            Vec::new()
        };
        let input = earning(today, vec![item], vec![row]);
        assert_eq!(said(case, &input), expected, "{case}");
    }

    let taken = monthly_pay(pay, PAY, on(-1));
    let refund = once(26);
    let input = earning(today, vec![taken, refund], vec![came(PAY, on(-1))]);
    assert_eq!(said("a deposit already another's", &input), Vec::new());
}

/// Pay that comes on its day is used by that date, so it puts no later one in doubt.
#[test]
fn regular_pay_on_time_raises_nothing_beyond_the_week() {
    let pay = CategoryId::new();
    let patterns = [
        ("weekly", vec![weekly(1, pay, date(2026, 1, 2))]),
        ("biweekly", vec![weekly(2, pay, date(2026, 1, 2))]),
        (
            "twice monthly",
            vec![
                monthly_pay(pay, PAY, date(2026, 1, 1)),
                monthly_pay(pay, PAY, date(2026, 1, 15)),
            ],
        ),
        ("monthly", vec![monthly_pay(pay, PAY, date(2026, 1, 31))]),
    ];
    for (case, items) in patterns {
        for days in 0..120 {
            let today = after(date(2027, 1, 1), days);
            let rows: Vec<ReceivedTransaction> = items
                .iter()
                .flat_map(|item| item.occurrences(date(2026, 11, 1), after(today, 1)))
                .map(|on| received(pay, usd(PAY), on))
                .collect();
            let input = earning(today, items.clone(), rows);
            let beyond = said(case, &input).iter().any(|caution| {
                matches!(caution, Caution::IncomeDueSoon { on, .. } if *on > after(today, 7))
            });
            assert!(!beyond, "{case}: only the week ahead, day {days}");
        }
    }
}

/// A pay with a bonus is the salary's, not a small benefit's that happens to be nearer by date.
#[test]
fn a_larger_deposit_goes_to_the_nearest_amount_before_the_nearest_date() {
    let pay = CategoryId::new();
    let salary = pay_on(pay, PAY, MONDAY);
    let with_bonus = received(pay, usd(490_000), FRIDAY);
    let benefit = pay_on(pay, 20_000, date(2027, 1, 23));
    let input = earning(
        FRIDAY,
        vec![salary.clone(), benefit.clone()],
        vec![with_bonus],
    );
    assert_eq!(
        still_added("a benefit to come", &input),
        (20_000, vec![due_soon(&benefit, date(2027, 1, 23))]),
    );

    let gone = pay_on(pay, 20_000, date(2027, 1, 21));
    let input = earning(FRIDAY, vec![salary, gone], vec![with_bonus]);
    assert_eq!(still_added("a benefit never seen", &input), (0, Vec::new()));
}

/// Two salaries the same day, both within 10% of what came: the closer amount is the one that did.
#[test]
fn the_closer_of_two_amounts_is_the_one_that_came() {
    let pay = CategoryId::new();
    let (first, second) = (pay_on(pay, PAY, MONDAY), pay_on(pay, 420_000, MONDAY));
    let input = earning(
        FRIDAY,
        vec![first.clone(), second],
        vec![received(pay, usd(420_000), FRIDAY)],
    );
    assert_eq!(
        still_added("the second came", &input),
        (PAY, vec![due_soon(&first, MONDAY)]),
    );
}

/// Income expected in an account that doesn't count is added nowhere, so there is nothing to doubt,
/// within the week or beyond it.
#[test]
fn income_for_an_uncounted_account_is_never_in_doubt() {
    let pay = CategoryId::new();
    let brokerage = AccountInput {
        include_in_forecast: false,
        ..cash("Brokerage", usd(0))
    };
    for (case, on) in [("this week", MONDAY), ("later", date(2027, 2, 20))] {
        let elsewhere = ItemInput {
            account_hint: Some(brokerage.id),
            ..pay_on(pay, PAY, on)
        };
        let rows = vec![received(pay, usd(PAY), date(2027, 1, 2))];
        let mut input = earning(FRIDAY, vec![elsewhere], rows);
        input.accounts.push(brokerage.clone());
        assert_eq!(said(case, &input), Vec::new(), "{case}");
    }
}

/// Asked from a later day, income more than a week after today can't have arrived.
#[test]
fn a_later_as_of_doubts_only_what_could_have_arrived() {
    let pay = CategoryId::new();
    let today = FRIDAY;
    let cases = [
        (
            "weeks after today",
            date(2027, 2, 10),
            date(2027, 2, 15),
            false,
        ),
        (
            "within a week of today",
            after(today, 3),
            after(today, 7),
            true,
        ),
        (
            "past a week from today",
            after(today, 3),
            after(today, 8),
            false,
        ),
    ];
    for (case, as_of, on, doubted) in cases {
        let item = pay_on(pay, PAY, on);
        let input = ForecastInput {
            as_of,
            ..earning(today, vec![item.clone()], Vec::new())
        };
        let expected = if doubted {
            vec![due_soon(&item, on)]
        } else {
            Vec::new()
        };
        assert_eq!(said(case, &input), expected, "{case}");
    }
}
