//! Planned income that arrived before its date (spec §8.9 R9d): it is in the balance, so neither the
//! forecast nor the cash projection may add it again. Pay is 4,000.00 due on Monday 25 January
//! 2027 unless a case says otherwise.

use std::collections::BTreeMap;

use jiff::civil::{Date, date};

use super::{
    cash, currency, eur, every, every_month, fixed_fund, household, hypothetical, inflow, line,
    one_off, stored, usd,
};
use crate::forecast::{
    AccountInput, BalanceInput, Caution, Forecast, ForecastInput, ForecastStatus, ItemInput,
    ReceivedTransaction, compute_cash_projection, compute_forecast, compute_free_money,
};
use crate::ids::{CategoryId, TransactionId};
use crate::money::Money;
use crate::plan::{CalendarMonth, IntervalUnit, MonthSpan};

mod doubt;
mod properties;

const PAY: i64 = 400_000;
const CASH: i64 = 1_000_000;
const FRIDAY: Date = date(2027, 1, 22);
const SATURDAY: Date = date(2027, 1, 23);
const MONDAY: Date = date(2027, 1, 25);

/// `CASH` in checking as of `today`, planning `items`, with `rows` received.
fn earning(today: Date, items: Vec<ItemInput>, rows: Vec<ReceivedTransaction>) -> ForecastInput {
    ForecastInput {
        today,
        as_of: today,
        include_income: true,
        emergency_funds: fixed_fund(usd(0)),
        accounts: vec![AccountInput {
            balance: Some(BalanceInput {
                on: today,
                minor_units: CASH,
            }),
            ..cash("Checking", usd(CASH))
        }],
        items,
        received_transactions: rows,
        ..household()
    }
}

fn received(category: CategoryId, amount: Money, on: Date) -> ReceivedTransaction {
    ReceivedTransaction {
        transaction: TransactionId::new(),
        category,
        currency: amount.currency,
        posted_on: on,
        received_minor: amount.minor_units,
        possible_duplicate: false,
    }
}

fn pay_on(category: CategoryId, minor: i64, on: Date) -> ItemInput {
    inflow(one_off("Salary", usd(minor), on, category))
}

fn weekly(every_weeks: u16, category: CategoryId, anchor_on: Date) -> ItemInput {
    ItemInput {
        category: Some(category),
        ..inflow(stored(
            "Salary",
            usd(PAY),
            every(every_weeks, IntervalUnit::Weeks, anchor_on),
        ))
    }
}

fn due_soon(item: &ItemInput, on: Date) -> Caution {
    Caution::IncomeDueSoon {
        item: item.source,
        name: item.name.clone(),
        on,
        amount: item.amount,
    }
}

/// What the forecast adds as income and what the projection does, in cents, and the income each
/// says may already have arrived. The two must agree.
fn still_added(case: &str, input: &ForecastInput) -> (i64, Vec<Caution>) {
    let soon = |cautions: &[Caution]| -> Vec<Caution> {
        cautions
            .iter()
            .filter(|caution| matches!(caution, Caution::IncomeDueSoon { .. }))
            .cloned()
            .collect()
    };
    let forecast = compute_forecast(input).unwrap();
    let projection = compute_cash_projection(input).unwrap();
    let dollars = projection
        .currencies
        .iter()
        .find(|row| row.currency == currency("USD"))
        .unwrap();
    let added: i64 = dollars.days.iter().map(|day| day.inflows.minor_units).sum();
    let last = dollars.days.last().unwrap();
    assert!(
        last.projected.minor_units == CASH + added,
        "{case}: the line ends on the cash and what it adds"
    );
    let counted = super::usd_totals(&forecast).planned_inflows.minor_units;
    assert!(counted == added, "{case}: the forecast and the line agree");
    let said = soon(&forecast.cautions);
    assert!(
        said == soon(&projection.cautions),
        "{case}: they say the same of what may have arrived"
    );
    (added, said)
}

/// The dates `forecast` lists as arrived on the line called Salary.
fn arrived(forecast: &Forecast) -> Vec<Date> {
    forecast
        .items
        .iter()
        .flat_map(|line| &line.payments)
        .filter(|payment| payment.paid_by.is_some())
        .map(|payment| payment.on)
        .collect()
}

#[test]
fn pay_that_came_on_friday_for_monday_counts_once_every_day() {
    let pay = CategoryId::new();
    for (case, today) in [
        ("Friday", FRIDAY),
        ("Saturday", SATURDAY),
        ("Sunday", date(2027, 1, 24)),
        ("Monday", MONDAY),
        ("Tuesday", date(2027, 1, 26)),
    ] {
        let input = earning(
            today,
            vec![pay_on(pay, PAY, MONDAY)],
            vec![received(pay, usd(PAY), FRIDAY)],
        );
        assert_eq!(still_added(case, &input), (0, Vec::new()), "{case}");
        let projection = compute_cash_projection(&input).unwrap();
        assert_eq!(projection.status, ForecastStatus::Firm, "{case}");
    }
}

/// What the plan's line says of it, whatever `include_income` says, and until its date has passed.
#[test]
fn pay_that_arrived_is_listed_with_its_deposit() {
    let pay = CategoryId::new();
    let deposit = received(pay, usd(PAY + 5_000), FRIDAY);
    for (case, today, include_income) in [
        ("before its date", SATURDAY, true),
        ("with income left out", SATURDAY, false),
        ("on its date", MONDAY, true),
    ] {
        let forecast = compute_forecast(&ForecastInput {
            include_income,
            ..earning(today, vec![pay_on(pay, PAY, MONDAY)], vec![deposit])
        })
        .unwrap();
        let listed = line(&forecast, "Salary");
        assert_eq!(listed.occurrences, 0, "{case}");
        assert_eq!(listed.counted, usd(0), "{case}");
        let [payment] = listed.payments.as_slice() else {
            panic!("{case}: one occurrence arrived");
        };
        assert_eq!((payment.on, payment.amount), (MONDAY, usd(PAY)), "{case}");
        let paid_by = payment.paid_by.unwrap();
        assert!(paid_by.transaction == deposit.transaction, "{case}");
        assert_eq!(paid_by.posted_on, FRIDAY, "{case}");
        assert_eq!(paid_by.amount, usd(PAY + 5_000), "{case}");
        assert_eq!(paid_by.difference, usd(5_000), "{case}");
        let left_out = super::usd_totals(&forecast).excluded_inflows;
        assert_eq!(left_out, usd(0), "{case}: nothing is left out either");
    }
}

/// Which deposits are the pay, asked on Saturday. Whatever isn't leaves it counted and said.
#[test]
fn a_deposit_is_the_pay_or_the_doubt_is_said() {
    let (pay, other) = (CategoryId::new(), CategoryId::new());
    let at = |minor| received(pay, usd(minor), FRIDAY);
    let duplicate = ReceivedTransaction {
        possible_duplicate: true,
        ..at(PAY)
    };
    let cases = [
        ("the exact amount", vec![at(PAY)], true),
        ("10% less", vec![at(360_000)], true),
        ("just over 10% less", vec![at(359_999)], false),
        ("with a bonus", vec![at(900_000)], true),
        (
            "7 days early",
            vec![received(pay, usd(PAY), date(2027, 1, 18))],
            true,
        ),
        (
            "8 days early",
            vec![received(pay, usd(PAY), date(2027, 1, 17))],
            false,
        ),
        ("nothing came", Vec::new(), false),
        (
            "filed elsewhere",
            vec![received(other, usd(PAY), FRIDAY)],
            false,
        ),
        ("in euros", vec![received(pay, eur(PAY), FRIDAY)], false),
        ("in two halves", vec![at(200_000), at(200_000)], false),
        ("a possible duplicate", vec![duplicate], false),
        (
            "a deposit and its duplicate",
            vec![at(PAY), duplicate],
            true,
        ),
        (
            "taken back whole",
            vec![at(PAY), received(pay, usd(-PAY), SATURDAY)],
            false,
        ),
        (
            "taken back and paid again",
            vec![at(PAY), at(-PAY), received(pay, usd(PAY), SATURDAY)],
            true,
        ),
        ("a part taken back", vec![at(PAY), at(-100_000)], true),
        (
            "an older amount out",
            vec![received(pay, usd(-PAY), date(2027, 1, 20)), at(PAY)],
            true,
        ),
        (
            "posted after today",
            vec![received(pay, usd(PAY), date(2027, 1, 24))],
            false,
        ),
    ];
    for (case, rows, is_the_pay) in cases {
        let item = pay_on(pay, PAY, MONDAY);
        let expected = if is_the_pay {
            (0, Vec::new())
        } else {
            (PAY, vec![due_soon(&item, MONDAY)])
        };
        let input = earning(SATURDAY, vec![item], rows);
        assert_eq!(still_added(case, &input), expected, "{case}");
    }
}

/// 4,000 due on the 25th and 5,000 on the 26th, in one category.
#[test]
fn two_salaries_in_one_category_are_told_apart() {
    let pay = CategoryId::new();
    let tuesday = date(2027, 1, 26);
    let (first, second) = (pay_on(pay, PAY, MONDAY), pay_on(pay, 500_000, tuesday));
    let deposit = |minor| received(pay, usd(minor), FRIDAY);
    let cases = [
        (
            "the smaller came",
            vec![deposit(PAY)],
            (500_000, vec![due_soon(&second, tuesday)]),
        ),
        (
            "the larger came",
            vec![deposit(500_000)],
            (PAY, vec![due_soon(&first, MONDAY)]),
        ),
        (
            "both came",
            vec![deposit(500_000), deposit(PAY)],
            (0, Vec::new()),
        ),
    ];
    for (case, rows, expected) in cases {
        let input = earning(SATURDAY, vec![first.clone(), second.clone()], rows);
        assert_eq!(still_added(case, &input), expected, "{case}");
    }

    let twin = pay_on(pay, PAY, MONDAY);
    let input = earning(SATURDAY, vec![first, twin], vec![deposit(PAY)]);
    let (added, said) = still_added("two alike", &input);
    assert_eq!(added, PAY, "one deposit is one pay");
    assert_eq!(said.len(), 1, "and the other is said");
}

/// Pay every Friday from the 1st, asked on Tuesday the 26th, and every other Friday, on the 22nd.
#[test]
fn a_late_pay_is_not_the_next_one() {
    let pay = CategoryId::new();
    let on = |day| received(pay, usd(PAY), date(2027, 1, day));
    let every_week = weekly(1, pay, date(2027, 1, 1));
    let every_other = weekly(2, pay, date(2027, 1, 1));
    let tuesday = date(2027, 1, 26);
    let next = date(2027, 1, 29);
    let cases = [
        (
            "last week's on Monday",
            &every_week,
            tuesday,
            vec![on(1), on(8), on(15), on(25)],
            false,
        ),
        (
            "this week's on Tuesday",
            &every_week,
            tuesday,
            vec![on(1), on(8), on(15), on(22), on(26)],
            true,
        ),
        (
            "half way, the one before paid",
            &every_other,
            FRIDAY,
            vec![on(1), on(15), on(22)],
            true,
        ),
        (
            "half way, the one before missing",
            &every_other,
            FRIDAY,
            vec![on(1), on(22)],
            false,
        ),
    ];
    for (case, item, today, rows, next_arrived) in cases {
        let input = earning(today, vec![item.clone()], rows);
        let (_, said) = still_added(case, &input);
        let listed = arrived(&compute_forecast(&input).unwrap());
        if next_arrived {
            assert_eq!((listed, said), (vec![next], Vec::new()), "{case}");
        } else {
            let doubt = vec![due_soon(item, next)];
            assert_eq!((listed, said), (Vec::new(), doubt), "{case}");
        }
    }
}

/// Pay on the 1st goes from 4,000 to 5,000 in February. What came on 29 January at the old amount
/// is February's only if February held that amount too.
#[test]
fn a_changed_plan_matches_the_amounts_its_month_held() {
    let pay = CategoryId::new();
    let friday = date(2027, 1, 29);
    let february = CalendarMonth::of(date(2027, 2, 1)).unwrap();
    let base = ItemInput {
        category: Some(pay),
        ..inflow(stored("Salary", usd(PAY), every_month(date(2026, 1, 1))))
    };
    let before = ItemInput {
        in_force: MonthSpan {
            from: None,
            until: Some(february),
        },
        ..base.clone()
    };
    let raised = |held: Vec<Money>| ItemInput {
        amount: usd(500_000),
        in_force: MonthSpan {
            from: Some(february),
            until: None,
        },
        also_matches: BTreeMap::from([(february, held)]),
        ..base.clone()
    };
    let first = date(2027, 2, 1);
    let on_new_year = received(pay, usd(PAY), date(2027, 1, 1));
    let cases = [
        ("the new amount", Vec::new(), 500_000, true),
        ("the old amount", Vec::new(), PAY, false),
        ("an amount it held", vec![usd(PAY)], PAY, true),
    ];
    for (case, held, came, is_the_pay) in cases {
        let items = vec![before.clone(), raised(held)];
        let rows = vec![on_new_year, received(pay, usd(came), friday)];
        let input = earning(friday, items, rows);
        let (_, said) = still_added(case, &input);
        let listed = arrived(&compute_forecast(&input).unwrap());
        let expected = if is_the_pay { vec![first] } else { Vec::new() };
        assert_eq!(listed, expected, "{case}");
        assert_eq!(said.is_empty(), is_the_pay, "{case}: or it is said");
    }
}

/// Income hinted at an account that doesn't count is in no total, so it takes no deposit from pay
/// that is; hinted at another counted account, the money is in the cash all the same.
#[test]
fn the_account_an_item_is_hinted_at() {
    let pay = CategoryId::new();
    let brokerage = AccountInput {
        include_in_forecast: false,
        ..cash("Brokerage", usd(0))
    };
    let savings = cash("Savings", usd(0));
    let elsewhere = ItemInput {
        account_hint: Some(brokerage.id),
        ..pay_on(pay, PAY, FRIDAY)
    };
    let hinted = ItemInput {
        account_hint: Some(savings.id),
        ..pay_on(pay, PAY, MONDAY)
    };
    let mut input = earning(
        SATURDAY,
        vec![elsewhere, hinted],
        vec![received(pay, usd(PAY), FRIDAY)],
    );
    input.accounts.extend([brokerage, savings]);
    assert_eq!(still_added("hints", &input), (0, Vec::new()));
}

/// A what-if's own income is imagined, so no deposit is it and it isn't said to have arrived; the
/// household's stored pay beside it is recognised as in any forecast.
#[test]
fn imagined_income_never_arrived() {
    let pay = CategoryId::new();
    let input = earning(
        SATURDAY,
        vec![
            hypothetical(0, pay_on(pay, PAY, MONDAY)),
            pay_on(pay, PAY, MONDAY),
        ],
        vec![received(pay, usd(PAY), FRIDAY)],
    );
    assert_eq!(still_added("what-if", &input), (PAY, Vec::new()));
}

/// With income left out there is nothing to count twice.
#[test]
fn a_forecast_without_income_raises_nothing() {
    let input = ForecastInput {
        include_income: false,
        ..earning(
            SATURDAY,
            vec![pay_on(CategoryId::new(), PAY, MONDAY)],
            Vec::new(),
        )
    };
    let forecast = compute_forecast(&input).unwrap();
    assert_eq!(forecast.cautions, []);
    assert_eq!(super::usd_totals(&forecast).excluded_inflows, usd(PAY));
}

/// Planned income never counts in free money, arrived or not.
#[test]
fn free_money_does_not_change() {
    let pay = CategoryId::new();
    let free = |rows| {
        let items = vec![pay_on(pay, PAY, MONDAY)];
        compute_free_money(&earning(SATURDAY, items, rows)).unwrap()
    };
    let arrived = free(vec![received(pay, usd(PAY), FRIDAY)]);
    assert!(arrived == free(Vec::new()), "a deposit changes nothing");
    assert_eq!(arrived.currencies[0].free_money, Some(usd(CASH)));
    assert_eq!(arrived.status, ForecastStatus::Firm);
}
