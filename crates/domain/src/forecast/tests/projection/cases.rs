//! Budgets of later months, income about to arrive, currencies with no account, and goals and
//! budgets of every shape.

use jiff::civil::{Date, date};

use super::{
    CHECKING, JAN_15, at, budget, cause, cause_of, currency, day, eur, every, fixed_fund, goal,
    held, inflow, low, monthly, on, one_off, planning, project, row, salary, spent, step, stored,
    usd,
};
use crate::accounts::LiquidityClass;
use crate::forecast::{
    AccountInput, Blocker, CashProjection, Caution, CurrencyProjection, ForecastInput,
    ForecastStatus, ItemInput, LowPoint, compute_free_money,
};
use crate::ids::CategoryId;
use crate::plan::IntervalUnit;

/// 1,500 with January's groceries spent: rent on the 20th, pay on the 25th, insurance on 10
/// February, and a groceries budget dated `groceries_on`.
fn budget_dated(groceries_on: Date) -> (ItemInput, ItemInput, ItemInput, CashProjection) {
    let food = CategoryId::new();
    let groceries = budget(monthly("Groceries", usd(90_000), groceries_on, food));
    let rent = monthly("Rent", usd(110_000), date(2027, 1, 20), CategoryId::new());
    let insurance = one_off(
        "Insurance",
        usd(40_000),
        date(2027, 2, 10),
        CategoryId::new(),
    );
    let answer = project(&ForecastInput {
        category_spent: vec![spent(food, 90_000)],
        items: vec![
            groceries.clone(),
            inflow(monthly(
                "Salary",
                usd(200_000),
                date(2027, 1, 25),
                CategoryId::new(),
            )),
            rent.clone(),
            insurance.clone(),
        ],
        ..on(JAN_15, 150_000)
    });
    (groceries, rent, insurance, answer)
}

/// Dated the 28th, February's groceries were once still in the line on the 20th: 900 of it was
/// already spoken for.
#[test]
fn a_later_months_budget_comes_off_its_first_day() {
    let february_20 = date(2027, 2, 20);
    let (groceries, rent, insurance, answer) = budget_dated(date(2027, 1, 28));
    assert_eq!(step(&answer, date(2027, 2, 1)), -90_000);
    assert_eq!(step(&answer, date(2027, 2, 28)), 0);
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: february_20,
            projected: usd(0),
            causes: vec![
                cause(&rent, february_20),
                cause_of(&groceries, date(2027, 2, 1), usd(90_000)),
                cause(&insurance, date(2027, 2, 10)),
            ],
        }
    );

    let (.., on_the_first) = budget_dated(date(2027, 1, 1));
    assert_eq!(
        row(&answer, "USD").days,
        row(&on_the_first, "USD").days,
        "the day a budget is dated changes nothing"
    );
}

/// The window ends on 14 April, before the 28th, and the whole of April's budget still counts.
#[test]
fn the_last_months_budget_counts_even_when_dated_after_the_window() {
    let (.., answer) = budget_dated(date(2027, 1, 28));
    assert_eq!(answer.through, date(2027, 4, 14));
    assert_eq!(step(&answer, date(2027, 4, 1)), -90_000);
}

/// 100 every Friday, 250 spent of January's five: 250 today, then each month's Fridays at once.
#[test]
fn a_weekly_budget_part_spent() {
    let food = CategoryId::new();
    let answer = project(&ForecastInput {
        category_spent: vec![spent(food, 25_000)],
        ..planning(vec![ItemInput {
            category: Some(food),
            ..budget(stored(
                "Groceries",
                usd(10_000),
                every(1, IntervalUnit::Weeks, date(2027, 1, 1)),
            ))
        }])
    });
    assert_eq!(day(&answer, JAN_15).outflows, usd(25_000));
    assert_eq!(at(&answer, date(2027, 1, 31)), 975_000);
    assert_eq!(step(&answer, date(2027, 2, 1)), -40_000);
    assert_eq!(step(&answer, date(2027, 2, 5)), 0);
    assert_eq!(step(&answer, date(2027, 3, 1)), -40_000);
    assert_eq!(step(&answer, date(2027, 4, 1)), -50_000);
}

#[test]
fn a_budget_every_three_months_comes_off_its_own_month() {
    let answer = project(&planning(vec![ItemInput {
        category: Some(CategoryId::new()),
        ..budget(stored(
            "Clothes",
            usd(60_000),
            every(3, IntervalUnit::Months, date(2026, 12, 15)),
        ))
    }]));
    assert_eq!(at(&answer, date(2027, 2, 28)), CHECKING);
    assert_eq!(step(&answer, date(2027, 3, 1)), -60_000);
    assert_eq!(at(&answer, date(2027, 4, 14)), CHECKING - 60_000);
}

/// What the first `through` day of the line says goals set aside in all, in cents.
fn set_aside_by(answer: &CashProjection, through: Date) -> i64 {
    row(answer, "USD")
        .days
        .iter()
        .filter(|day| day.on <= through)
        .map(|day| day.set_aside.minor_units)
        .sum()
}

#[test]
fn goals_of_every_shape() {
    let with = |start, due, spent| {
        project(&planning(vec![goal(
            "Goal",
            usd(10_000),
            start,
            due,
            spent,
        )]))
    };
    let end = date(2027, 4, 14);

    let later = with(date(2027, 2, 1), date(2027, 2, 11), 0);
    assert_eq!(set_aside_by(&later, date(2027, 1, 31)), 0, "not started");
    assert_eq!(set_aside_by(&later, date(2027, 2, 6)), 5_000, "half way");
    assert_eq!(set_aside_by(&later, date(2027, 2, 11)), 10_000, "due");
    assert_eq!(set_aside_by(&later, end), 10_000, "and no more");

    // Half way at 50.00, with 70.00 spent.
    let ahead = with(date(2027, 1, 5), date(2027, 1, 25), 7_000);
    assert_eq!(set_aside_by(&ahead, JAN_15), 0, "ahead of itself");
    assert_eq!(set_aside_by(&ahead, date(2027, 1, 20)), 500, "caught up");
    assert_eq!(set_aside_by(&ahead, end), 3_000);

    let overdue = with(date(2026, 1, 5), date(2027, 1, 5), 4_000);
    assert_eq!(set_aside_by(&overdue, JAN_15), 6_000, "all of it, today");
    assert_eq!(set_aside_by(&overdue, end), 6_000);

    let overspent = with(date(2026, 1, 5), date(2027, 3, 5), 14_000);
    assert_eq!(set_aside_by(&overspent, end), 0);
}

/// As of 23 January with 5,000, salary on the 25th and rent of 3,500 on 1 February.
fn payday_on(payday: Date) -> (ItemInput, CashProjection) {
    let pay = inflow(one_off("Salary", usd(400_000), payday, CategoryId::new()));
    let answer = project(&ForecastInput {
        items: vec![
            pay.clone(),
            monthly("Rent", usd(350_000), date(2027, 2, 1), CategoryId::new()),
        ],
        ..on(date(2027, 1, 23), 500_000)
    });
    (pay, answer)
}

fn due_soon(pay: &ItemInput, on: Date) -> Caution {
    Caution::IncomeDueSoon {
        item: pay.source,
        name: pay.name.clone(),
        on,
        amount: pay.amount,
    }
}

/// Paid on Friday for a Monday, it is in the balance and would count twice.
#[test]
fn income_due_within_a_week_raises_a_caution() {
    let monday = date(2027, 1, 25);
    let (pay, answer) = payday_on(monday);
    assert_eq!(at(&answer, date(2027, 2, 1)), 550_000, "it still counts");
    assert_eq!(answer.cautions, [due_soon(&pay, monday)]);
    assert_eq!(answer.status, ForecastStatus::Provisional);

    let week_on = date(2027, 1, 30);
    let (pay, answer) = payday_on(week_on);
    assert_eq!(
        answer.cautions,
        [due_soon(&pay, week_on)],
        "the seventh day"
    );
    let (_, answer) = payday_on(date(2027, 1, 31));
    assert_eq!(answer.cautions, [], "the eighth day");
    assert_eq!(answer.status, ForecastStatus::Firm);
    let (_, answer) = payday_on(date(2027, 1, 23));
    assert_eq!(answer.cautions, [], "due today, it isn't counted at all");
}

/// The 10,000 household with euro income on the 20th and rent on the 28th, and `accounts` too.
fn earning_euros(accounts: Vec<AccountInput>) -> ForecastInput {
    let mut input = planning(vec![
        inflow(monthly(
            "Salaire",
            eur(400_000),
            date(2027, 1, 20),
            CategoryId::new(),
        )),
        monthly("Loyer", eur(100_000), date(2027, 1, 28), CategoryId::new()),
    ]);
    input.emergency_funds.extend(fixed_fund(eur(0)));
    input.accounts.extend(accounts);
    input
}

/// Money in a brokerage or an excluded account is no cash, and a closed card is only a debt, so
/// none of them is somewhere euros could land.
#[test]
fn a_currency_with_no_open_counted_account_has_no_line() {
    let konto = held("Konto", eur(500_000), JAN_15);
    let households = [
        ("none", Vec::new()),
        (
            "invested",
            vec![AccountInput {
                liquidity: LiquidityClass::Invested,
                ..konto.clone()
            }],
        ),
        (
            "excluded",
            vec![AccountInput {
                include_in_forecast: false,
                ..konto.clone()
            }],
        ),
        (
            "a closed card",
            vec![AccountInput {
                liquidity: LiquidityClass::ShortTermLiability,
                closed: true,
                ..held("Karte", eur(0), JAN_15)
            }],
        ),
    ];
    let blocked = [Blocker::NoCountedAccountInCurrency {
        currency: currency("EUR"),
    }];
    for (case, accounts) in households {
        let input = earning_euros(accounts);
        let answer = project(&input);
        assert_eq!(answer.blockers.as_slice(), &blocked, "{case}");
        assert_eq!(answer.status, ForecastStatus::Provisional, "{case}");
        assert!(
            !answer
                .cautions
                .iter()
                .any(|caution| matches!(caution, Caution::IncomeDueSoon { .. })),
            "{case}: no line to be too high"
        );
        assert_eq!(
            *row(&answer, "EUR"),
            CurrencyProjection {
                currency: currency("EUR"),
                emergency_fund_target: eur(0),
                days: Vec::new(),
                low_point: None,
                dips_into_emergency_fund: false,
            },
            "{case}"
        );
        assert_eq!(low(&answer).projected, usd(CHECKING), "{case}: dollars do");

        let free = compute_free_money(&input).unwrap();
        assert_eq!(free.blockers.as_slice(), &blocked, "{case}: free money");
        assert_eq!(free.status, ForecastStatus::Provisional, "{case}");
        let numbers: Vec<_> = free
            .currencies
            .iter()
            .map(|row| (row.currency, row.free_money, row.shortfall))
            .collect();
        assert_eq!(
            numbers,
            [
                (currency("EUR"), None, None),
                (currency("USD"), Some(usd(CHECKING)), Some(usd(0)))
            ],
            "{case}"
        );
    }

    let answer = project(&earning_euros(vec![konto]));
    assert_eq!(answer.blockers, [], "an open account in euros counts");
}

/// An open card has a line, for what will be charged to it, but nobody is paid on a card: the
/// salary has nowhere to land, and three rents take the line down.
#[test]
fn income_in_a_currency_held_only_on_a_card_is_left_out() {
    let card = AccountInput {
        liquidity: LiquidityClass::ShortTermLiability,
        ..held("Karte", eur(0), JAN_15)
    };
    let closed_account = AccountInput {
        closed: true,
        ..held("Konto", eur(0), JAN_15)
    };
    for (case, accounts) in [
        ("a card", vec![card.clone()]),
        ("a card and a closed account", vec![card, closed_account]),
    ] {
        let answer = project(&earning_euros(accounts));
        assert_eq!(answer.blockers, [], "{case}");
        let euros = row(&answer, "EUR");
        assert!(
            euros.days.iter().all(|day| day.inflows == eur(0)),
            "{case}: no income"
        );
        let low = euros.low_point.as_ref().unwrap();
        assert_eq!(low.on, date(2027, 3, 28), "{case}");
        assert_eq!(low.projected, eur(-300_000), "{case}");
    }
}

#[test]
fn two_currencies_each_have_their_line() {
    let rent = monthly("Rent", usd(200_000), date(2027, 1, 20), CategoryId::new());
    let loyer = monthly("Loyer", eur(100_000), date(2027, 1, 28), CategoryId::new());
    let mut input = planning(vec![loyer.clone(), rent, salary()]);
    input.emergency_funds.extend(fixed_fund(eur(250_000)));
    input.accounts.push(held("Konto", eur(500_000), JAN_15));
    let answer = project(&input);

    assert_eq!(answer.status, ForecastStatus::Firm);
    let dollars = row(&answer, "USD");
    assert_eq!(low(&answer).on, date(2027, 1, 20));
    assert_eq!(low(&answer).projected, usd(800_000));
    assert!(!dollars.dips_into_emergency_fund);
    let euros = row(&answer, "EUR");
    assert_eq!(euros.days.len(), dollars.days.len());
    assert!(euros.dips_into_emergency_fund, "2,000 is below 2,500");
    assert_eq!(
        euros.low_point,
        Some(LowPoint {
            on: date(2027, 3, 28),
            projected: eur(200_000),
            causes: vec![
                cause(&loyer, date(2027, 1, 28)),
                cause(&loyer, date(2027, 2, 28)),
                cause(&loyer, date(2027, 3, 28)),
            ],
        })
    );
}
