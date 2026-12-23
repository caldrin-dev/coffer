//! The cash projection (money redesign §4.5, §10.1, §10.8, §10.9), worked by hand from the dates
//! and amounts here. Most cases are as of 15 January 2027, in dollars, with checking holding
//! 10,000.00.

use std::collections::BTreeMap;

use jiff::civil::{Date, date};

use super::{
    budget, cash, currency, eur, every, fixed_fund, goal, household, inflow, monthly, one_off,
    paid_on, spent, stored, usd, with_spending,
};
use crate::accounts::LiquidityClass;
use crate::forecast::{
    AccountInput, BalanceInput, Blocker, CashProjection, Caution, CurrencyProjection,
    ForecastError, ForecastInput, ForecastStatus, ItemInput, LowPoint, LowPointCause, ProjectedDay,
    compute_cash_projection,
};
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::{CalendarMonth, EmergencyFunds, MonthSpan, PlanTier, SettlementKind};

mod cases;
mod causes;

const JAN_15: Date = date(2027, 1, 15);
const CHECKING: i64 = 1_000_000;

/// Checking holding `checking` as of the day before `today`, an emergency fund of 0 and nothing
/// planned.
fn on(today: Date, checking: i64) -> ForecastInput {
    ForecastInput {
        today,
        as_of: today,
        emergency_funds: fixed_fund(usd(0)),
        accounts: vec![held("Checking", usd(checking), today)],
        ..household()
    }
}

/// A counted cash account holding `balance` as of the day before `today`.
fn held(name: &str, balance: Money, today: Date) -> AccountInput {
    AccountInput {
        balance: Some(BalanceInput {
            on: today.yesterday().unwrap(),
            minor_units: balance.minor_units,
        }),
        ..cash(name, balance)
    }
}

/// The 10,000.00 household of 15 January, planning `items`.
fn planning(items: Vec<ItemInput>) -> ForecastInput {
    ForecastInput {
        items,
        ..on(JAN_15, CHECKING)
    }
}

/// The projection of `input`, last month's bills paid on their dates and each category's
/// spending one transaction, as the forecast's tests mean it.
fn project(input: &ForecastInput) -> CashProjection {
    compute_cash_projection(&with_spending(input)).unwrap()
}

fn row<'a>(answer: &'a CashProjection, code: &str) -> &'a CurrencyProjection {
    answer
        .currencies
        .iter()
        .find(|row| row.currency == currency(code))
        .unwrap()
}

fn day(answer: &CashProjection, on: Date) -> ProjectedDay {
    *row(answer, "USD")
        .days
        .iter()
        .find(|day| day.on == on)
        .unwrap()
}

/// What the line stands at on `on`, in cents.
fn at(answer: &CashProjection, on: Date) -> i64 {
    day(answer, on).projected.minor_units
}

/// How much the line moves from the day before `on` to `on`, in cents.
fn step(answer: &CashProjection, on: Date) -> i64 {
    at(answer, on) - at(answer, on.yesterday().unwrap())
}

fn low(answer: &CashProjection) -> &LowPoint {
    row(answer, "USD").low_point.as_ref().unwrap()
}

/// `item` due on `on`, for its whole amount.
fn cause(item: &ItemInput, on: Date) -> LowPointCause {
    cause_of(item, on, item.amount)
}

fn cause_of(item: &ItemInput, on: Date, amount: Money) -> LowPointCause {
    LowPointCause {
        source: item.source,
        name: item.name.clone(),
        on,
        amount,
    }
}

fn rent(category: CategoryId) -> ItemInput {
    monthly("Rent", usd(200_000), date(2027, 1, 20), category)
}

fn salary() -> ItemInput {
    inflow(monthly(
        "Salary",
        usd(400_000),
        date(2027, 1, 25),
        CategoryId::new(),
    ))
}

#[test]
fn the_line_in_order() {
    let (home, food) = (CategoryId::new(), CategoryId::new());
    let answer = project(&ForecastInput {
        category_spent: vec![spent(food, 25_000)],
        ..planning(vec![
            rent(home),
            ItemInput {
                tier: Some(PlanTier::Essentials),
                ..budget(monthly("Groceries", usd(60_000), date(2027, 1, 1), food))
            },
            salary(),
            // 184 of its 365 days gone, at 2.00 a day: 368.00.
            goal("Trip", usd(73_000), date(2026, 7, 15), date(2027, 7, 15), 0),
        ])
    });

    assert_eq!(answer.as_of, JAN_15);
    assert_eq!(answer.through, date(2027, 4, 14));
    assert_eq!(answer.status, ForecastStatus::Firm);
    assert_eq!(answer.blockers, []);
    assert_eq!(answer.cautions, []);
    let dollars = row(&answer, "USD");
    // 17 days left of January, 28, 31, and 14 of April.
    assert_eq!(dollars.days.len(), 90, "a point a day");
    assert_eq!(
        dollars.days[0],
        ProjectedDay {
            on: JAN_15,
            projected: usd(928_200),
            outflows: usd(35_000),
            inflows: usd(0),
            set_aside: usd(36_800),
        },
        "10,000 less groceries' 350 and the goal's 368"
    );
    assert_eq!(step(&answer, date(2027, 1, 16)), -200, "the goal alone");
    assert_eq!(step(&answer, date(2027, 1, 20)), -200_200, "rent");
    assert_eq!(step(&answer, date(2027, 1, 25)), 399_800, "salary");
    assert_eq!(step(&answer, date(2027, 1, 31)), -200, "nothing due");
    assert_eq!(step(&answer, date(2027, 2, 1)), -60_200, "groceries");
    assert_eq!(
        day(&answer, date(2027, 2, 1)),
        ProjectedDay {
            on: date(2027, 2, 1),
            // 9,282 less 17 days of the goal, rent and groceries, with the salary.
            projected: usd(928_200 - 3_400 - 200_000 - 60_000 + 400_000),
            outflows: usd(60_000),
            inflows: usd(0),
            set_aside: usd(200),
        }
    );
}

/// What a goal sets aside is what it has by that day, as free money says it, so the day after
/// today is never lost: this one goes from nothing to its whole 100.00 overnight.
#[test]
fn a_goal_due_tomorrow_comes_off_tomorrow() {
    let answer = project(&planning(vec![goal(
        "Gift",
        usd(10_000),
        JAN_15,
        date(2027, 1, 16),
        0,
    )]));
    assert_eq!(at(&answer, JAN_15), CHECKING);
    assert_eq!(day(&answer, date(2027, 1, 16)).set_aside, usd(10_000));
    assert_eq!(at(&answer, date(2027, 4, 14)), CHECKING - 10_000);
}

#[test]
fn the_low_point_is_the_earliest_lowest_day_with_its_causes() {
    let march_14 = date(2027, 3, 14);
    let insurance = one_off("Insurance", usd(20_000), march_14, CategoryId::new());
    let tax = one_off("Property tax", usd(300_000), march_14, CategoryId::new());
    let answer = project(&planning(vec![insurance.clone(), tax.clone()]));

    assert_eq!(at(&answer, date(2027, 4, 14)), 680_000, "still as low");
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: march_14,
            projected: usd(680_000),
            causes: vec![cause(&tax, march_14), cause(&insurance, march_14)],
        }
    );
}

/// Four things due the same day name the three largest.
#[test]
fn a_low_point_names_at_most_three_causes() {
    let february_10 = date(2027, 2, 10);
    let due: Vec<ItemInput> = [("A", 1_000), ("B", 4_000), ("C", 2_000), ("D", 3_000)]
        .into_iter()
        .map(|(name, minor)| one_off(name, usd(minor), february_10, CategoryId::new()))
        .collect();
    let answer = project(&planning(due.clone()));
    assert_eq!(
        low(&answer).causes,
        [&due[1], &due[3], &due[2]].map(|item| cause(item, february_10))
    );
}

#[test]
fn a_bill_paid_early_never_lowers_the_line() {
    let home = CategoryId::new();
    let bill = one_off("Repair", usd(200_000), date(2027, 1, 20), home);
    let unpaid = project(&planning(vec![bill.clone()]));
    assert_eq!(step(&unpaid, date(2027, 1, 20)), -200_000);

    let paid = project(&ForecastInput {
        category_spent: vec![spent(home, 200_000)],
        spent_transactions: vec![paid_on(home, usd(200_000), date(2027, 1, 14))],
        ..planning(vec![bill])
    });
    assert!(
        row(&paid, "USD")
            .days
            .iter()
            .all(|day| day.projected == usd(CHECKING)),
        "the balance already shows it"
    );
}

#[test]
fn income_counts_whatever_the_setting() {
    let with = |include_income, horizon_months| {
        project(&ForecastInput {
            horizon_months,
            include_income,
            ..planning(vec![salary()])
        })
    };
    let answer = with(false, 1);
    assert_eq!(answer, with(true, 12));
    assert_eq!(step(&answer, date(2027, 1, 25)), 400_000);
    assert_eq!(day(&answer, date(2027, 1, 25)).inflows, usd(400_000));
}

/// Income due today may already be in the balance, so it counts from tomorrow.
#[test]
fn income_due_today_is_left_out() {
    let answer = project(&planning(vec![inflow(one_off(
        "Refund",
        usd(5_000),
        JAN_15,
        CategoryId::new(),
    ))]));
    assert_eq!(at(&answer, date(2027, 4, 14)), CHECKING);
}

#[test]
fn income_hinted_to_an_uncounted_account_is_left_out() {
    let brokerage = AccountInput {
        liquidity: LiquidityClass::Invested,
        ..held("Brokerage", usd(0), JAN_15)
    };
    let hinted = ItemInput {
        account_hint: Some(brokerage.id),
        ..salary()
    };
    let mut input = planning(vec![hinted]);
    input.accounts.push(brokerage);
    let answer = project(&input);

    assert_eq!(at(&answer, date(2027, 4, 14)), CHECKING);
    assert!(
        matches!(
            answer.cautions.as_slice(),
            [Caution::ItemHintNotCounted { .. }]
        ),
        "and it says so"
    );
}

#[test]
fn each_occurrence_takes_its_months_version() {
    let old = monthly("Rent", usd(100_000), date(2027, 1, 20), CategoryId::new());
    let february: CalendarMonth = "2027-02".parse().unwrap();
    let march: CalendarMonth = "2027-03".parse().unwrap();
    let new = ItemInput {
        amount: usd(80_000),
        in_force: MonthSpan {
            from: Some(february),
            until: Some(march),
        },
        ..old.clone()
    };
    let old = ItemInput {
        in_force: MonthSpan {
            from: None,
            until: Some(february),
        },
        ..old
    };
    let answer = project(&planning(vec![old.clone(), new.clone()]));

    assert_eq!(step(&answer, date(2027, 1, 20)), -100_000);
    assert_eq!(step(&answer, date(2027, 2, 20)), -80_000);
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: date(2027, 2, 20),
            projected: usd(820_000),
            causes: vec![
                cause(&old, date(2027, 1, 20)),
                cause(&new, date(2027, 2, 20))
            ],
        }
    );
}

#[test]
fn a_settled_month_needs_nothing() {
    let february: CalendarMonth = "2027-02".parse().unwrap();
    let answer = project(&planning(vec![ItemInput {
        settled: BTreeMap::from([(february, SettlementKind::Skipped)]),
        ..rent(CategoryId::new())
    }]));
    assert_eq!(step(&answer, date(2027, 1, 20)), -200_000);
    assert_eq!(step(&answer, date(2027, 2, 20)), 0);
    assert_eq!(step(&answer, date(2027, 3, 20)), -200_000);
}

#[test]
fn an_unpaid_bill_from_before_today_comes_off_today() {
    let answer = project(&planning(vec![one_off(
        "Repair",
        usd(30_000),
        date(2027, 1, 10),
        CategoryId::new(),
    )]));
    assert_eq!(day(&answer, JAN_15).outflows, usd(30_000));
    assert_eq!(at(&answer, JAN_15), 970_000);
    assert_eq!(at(&answer, date(2027, 4, 14)), 970_000, "once");
}

/// 10,000 less a bill of 1,500: 8,500 at the lowest.
#[test]
fn dips_into_the_emergency_fund() {
    let with = |emergency_funds| {
        project(&ForecastInput {
            emergency_funds,
            ..planning(vec![one_off(
                "Roof",
                usd(150_000),
                date(2027, 2, 10),
                CategoryId::new(),
            )])
        })
    };
    let short = with(fixed_fund(usd(900_000)));
    assert_eq!(row(&short, "USD").emergency_fund_target, usd(900_000));
    assert!(row(&short, "USD").dips_into_emergency_fund);
    assert_eq!(short.cautions, [], "the projection says it itself");
    assert_eq!(short.status, ForecastStatus::Firm);

    let level = with(fixed_fund(usd(850_000)));
    assert!(!row(&level, "USD").dips_into_emergency_fund, "just enough");

    let unset = with(EmergencyFunds::new());
    assert_eq!(row(&unset, "USD").emergency_fund_target, usd(0));
    assert!(!row(&unset, "USD").dips_into_emergency_fund);
    assert_eq!(
        unset.cautions,
        [Caution::EmergencyFundNotSet {
            currency: currency("USD")
        }]
    );
    assert_eq!(unset.status, ForecastStatus::Provisional);
}

/// Below 0 with no target set, there is no emergency fund to dip into.
#[test]
fn without_a_target_nothing_dips_into_it() {
    let answer = project(&ForecastInput {
        emergency_funds: EmergencyFunds::new(),
        ..planning(vec![one_off(
            "Roof",
            usd(CHECKING + 1),
            date(2027, 2, 10),
            CategoryId::new(),
        )])
    });
    assert_eq!(low(&answer).projected, usd(-1));
    assert!(!row(&answer, "USD").dips_into_emergency_fund);
}

#[test]
fn a_missing_balance_blocks_only_its_currency() {
    let euros = AccountInput {
        balance: None,
        ..cash("Livret", eur(0))
    };
    let mut input = planning(Vec::new());
    input.emergency_funds.extend(fixed_fund(eur(5_000)));
    let blocker = Blocker::BalanceMissing {
        account: euros.id,
        name: euros.name.clone(),
    };
    input.accounts.push(euros);
    let answer = project(&input);

    assert_eq!(answer.blockers, [blocker]);
    assert_eq!(answer.status, ForecastStatus::Provisional);
    assert_eq!(low(&answer).projected, usd(CHECKING));
    assert_eq!(
        *row(&answer, "EUR"),
        CurrencyProjection {
            currency: currency("EUR"),
            emergency_fund_target: eur(5_000),
            days: Vec::new(),
            low_point: None,
            dips_into_emergency_fund: false,
        }
    );
}

#[test]
fn with_no_account_counted_there_is_no_line() {
    let answer = project(&ForecastInput {
        accounts: Vec::new(),
        ..planning(vec![rent(CategoryId::new())])
    });
    assert_eq!(answer.status, ForecastStatus::Unavailable);
    assert_eq!(answer.blockers, [Blocker::NoCountedAccounts]);
    assert_eq!(row(&answer, "USD").low_point, None);
}

/// 30 April is the same day three months on, clamped, and it isn't in the window.
#[test]
fn the_window_is_three_months_less_a_day() {
    let today = date(2027, 1, 31);
    let answer = project(&ForecastInput {
        items: vec![
            one_off("Last day", usd(100), date(2027, 4, 29), CategoryId::new()),
            one_off("After it", usd(1_000), date(2027, 4, 30), CategoryId::new()),
        ],
        ..on(today, CHECKING)
    });
    assert_eq!(answer.through, date(2027, 4, 29));
    let last = row(&answer, "USD").days.last().unwrap();
    assert_eq!(last.on, date(2027, 4, 29));
    assert_eq!(last.projected, usd(CHECKING - 100));
}

/// What one number can't hold is refused, never wrapped.
#[test]
fn a_line_too_large_is_refused() {
    let bill = |minor| stored_on(minor, date(2027, 2, 10));
    let input = ForecastInput {
        items: vec![bill(i64::MAX), bill(i64::MAX)],
        ..on(JAN_15, 0)
    };
    assert_eq!(
        compute_cash_projection(&input),
        Err(ForecastError::OutOfRange)
    );
    assert_eq!(
        compute_cash_projection(&on(Date::MAX, 0)),
        Err(ForecastError::OutOfRange),
        "nor is there a window past the calendar's end"
    );
}

fn stored_on(minor: i64, on: Date) -> ItemInput {
    stored("Item", usd(minor), crate::plan::PlanSchedule::OneOff { on })
}
