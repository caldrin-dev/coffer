//! What the low point says caused it: what took the line down since its last peak, or since the
//! cash available when no day is above it.

use jiff::civil::date;

use super::{
    CHECKING, JAN_15, at, budget, cause, goal, inflow, low, monthly, on, one_off, planning,
    project, salary, spent, stored, usd,
};
use crate::forecast::{ForecastInput, ItemInput, LowPoint, compute_cash_projection};
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::{IntervalUnit, PlanSchedule};

/// An outflow once, on 10 February unless the case says otherwise.
fn once(name: &str, minor: i64, day: jiff::civil::Date) -> ItemInput {
    one_off(name, usd(minor), day, CategoryId::new())
}

fn income_once(name: &str, minor: i64, day: jiff::civil::Date) -> ItemInput {
    inflow(once(name, minor, day))
}

/// Interest of 1.50 after the property tax doesn't make the phone bill the cause.
#[test]
fn a_small_income_hides_no_cause() {
    let tax = once("Property tax", 300_000, date(2027, 2, 5));
    let phone = monthly("Phone", usd(2_000), date(2027, 2, 12), CategoryId::new());
    let interest = monthly("Interest", usd(150), date(2027, 2, 10), CategoryId::new());
    let answer = project(&planning(vec![
        phone.clone(),
        tax.clone(),
        inflow(interest),
        income_once("Bonus", 900_000, date(2027, 3, 1)),
    ]));
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: date(2027, 2, 12),
            projected: usd(698_150),
            causes: vec![
                cause(&tax, date(2027, 2, 5)),
                cause(&phone, date(2027, 2, 12))
            ],
        }
    );
}

/// 11,900 on 5 March is the last peak: the tax and the rent after it are named, the two rents
/// before it aren't.
#[test]
fn weekly_pay_hides_no_cause() {
    let tax = once("Property tax", 300_000, date(2027, 3, 10));
    let rent = monthly("Rent", usd(80_000), JAN_15, CategoryId::new());
    let pay = inflow(stored(
        "Pay",
        usd(50_000),
        super::every(1, IntervalUnit::Weeks, date(2027, 1, 22)),
    ));
    let answer = project(&planning(vec![rent.clone(), pay, tax.clone()]));
    assert_eq!(at(&answer, date(2027, 3, 5)), 1_190_000);
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: date(2027, 3, 15),
            projected: usd(860_000),
            causes: vec![
                cause(&tax, date(2027, 3, 10)),
                cause(&rent, date(2027, 3, 15))
            ],
        }
    );
}

/// 100 a day for 89 days outweighs a kettle.
#[test]
fn a_goal_is_named_with_what_it_set_aside() {
    let trip = goal("Trip", usd(900_000), JAN_15, date(2027, 4, 15), 0);
    let kettle = once("Kettle", 2_000, date(2027, 2, 5));
    let answer = project(&planning(vec![kettle.clone(), trip.clone()]));
    let last = date(2027, 4, 14);
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: last,
            projected: usd(108_000),
            causes: vec![
                super::cause_of(&trip, last, usd(890_000)),
                cause(&kettle, date(2027, 2, 5)),
            ],
        }
    );
}

/// From a peak after today, a goal has only what it set aside since: 25 January is the peak, and
/// 10 February is 16 days of 100 later.
#[test]
fn a_goal_counts_from_the_peak() {
    let trip = goal("Trip", usd(900_000), JAN_15, date(2027, 4, 15), 0);
    let roof = once("Roof", 1_200_000, date(2027, 2, 10));
    let answer = project(&planning(vec![
        trip.clone(),
        roof.clone(),
        salary(),
        income_once("Bonus", 900_000, date(2027, 2, 11)),
    ]));
    let bottom = date(2027, 2, 10);
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: bottom,
            projected: usd(CHECKING - 260_000 + 400_000 - 1_200_000),
            causes: vec![
                cause(&roof, bottom),
                super::cause_of(&trip, bottom, usd(160_000)),
            ],
        }
    );
}

#[test]
fn a_late_bill_causes_a_low_point_today() {
    let roof = once("Roof", 500_000, date(2027, 1, 10));
    let answer = project(&planning(vec![roof.clone(), salary()]));
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: JAN_15,
            projected: usd(500_000),
            causes: vec![cause(&roof, date(2027, 1, 10))],
        }
    );
}

/// Due on 10 December and 10 January, with neither paid.
#[test]
fn a_bill_late_twice_is_named_for_each_date() {
    let rent = ItemInput {
        schedule: PlanSchedule::Recurring {
            every: 1,
            unit: IntervalUnit::Months,
            anchor_on: date(2026, 6, 10),
            end_on: Some(date(2027, 1, 31)),
        },
        ..monthly("Rent", usd(20_000), JAN_15, CategoryId::new())
    };
    let answer = compute_cash_projection(&planning(vec![rent.clone()])).unwrap();
    assert_eq!(low(&answer).projected, usd(CHECKING - 40_000));
    assert_eq!(
        low(&answer).causes,
        [
            cause(&rent, date(2026, 12, 10)),
            cause(&rent, date(2027, 1, 10))
        ]
    );
}

/// 600 planned and 250 spent: the 350 left, today, and not the 600.
#[test]
fn a_budget_is_named_with_what_it_still_needs() {
    let food = CategoryId::new();
    let groceries = budget(monthly("Groceries", usd(60_000), date(2027, 1, 28), food));
    let answer = project(&ForecastInput {
        category_spent: vec![spent(food, 25_000)],
        ..planning(vec![groceries.clone(), salary()])
    });
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: JAN_15,
            projected: usd(CHECKING - 35_000),
            causes: vec![super::cause_of(&groceries, JAN_15, usd(35_000))],
        }
    );
}

#[test]
fn what_is_due_today_causes_a_low_point_today() {
    let tyres = once("Tyres", 50_000, JAN_15);
    let answer = project(&planning(vec![salary(), tyres.clone()]));
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: JAN_15,
            projected: usd(950_000),
            causes: vec![cause(&tyres, JAN_15)],
        }
    );
}

#[test]
fn no_cause_when_nothing_lowered_the_line() {
    let answer = project(&planning(vec![salary()]));
    assert_eq!(
        *low(&answer),
        LowPoint {
            on: JAN_15,
            projected: usd(CHECKING),
            causes: Vec::new(),
        }
    );
}

/// 1,000, then 2,000 on 20 January, 1,500, and 2,000 again: the dip was made good, so only what
/// came after the later peak is named.
#[test]
fn a_dip_made_good_before_the_last_peak_is_no_cause() {
    let tax = once("Property tax", 180_000, date(2027, 2, 10));
    let answer = project(&ForecastInput {
        items: vec![
            income_once("Pay", 100_000, date(2027, 1, 20)),
            once("Repair", 50_000, date(2027, 1, 22)),
            income_once("Refund", 50_000, date(2027, 1, 25)),
            tax.clone(),
        ],
        ..on(JAN_15, 100_000)
    });
    assert_eq!(low(&answer).projected, usd(20_000));
    assert_eq!(low(&answer).causes, [cause(&tax, date(2027, 2, 10))]);
}

/// The peak is a day's end, so what was due that day is already off it.
#[test]
fn what_is_due_on_the_peak_day_is_no_cause() {
    let tax = once("Property tax", 200_000, date(2027, 2, 10));
    let answer = project(&ForecastInput {
        items: vec![
            income_once("Pay", 300_000, date(2027, 1, 20)),
            once("Rent", 150_000, date(2027, 1, 20)),
            tax.clone(),
        ],
        ..on(JAN_15, 100_000)
    });
    assert_eq!(low(&answer).projected, usd(50_000));
    assert_eq!(low(&answer).causes, [cause(&tax, date(2027, 2, 10))]);
}

/// Back at the cash available and no higher, the line still starts from today, so all that was
/// due since is named.
#[test]
fn a_line_only_back_at_the_cash_available_counts_from_today() {
    let february_10 = date(2027, 2, 10);
    let rent = once("Rent", 200_000, date(2027, 1, 20));
    let tax = once("Property tax", 150_000, february_10);
    let insurance = once("Insurance", 100_000, february_10);
    let answer = project(&planning(vec![
        insurance.clone(),
        tax.clone(),
        rent.clone(),
        income_once("Pay", 200_000, date(2027, 1, 25)),
    ]));
    assert_eq!(low(&answer).projected, usd(750_000));
    assert_eq!(
        low(&answer).causes,
        [
            cause(&rent, date(2027, 1, 20)),
            cause(&tax, february_10),
            cause(&insurance, february_10)
        ]
    );
}

#[test]
fn equal_causes_go_by_date_then_name() {
    let (second, third) = (date(2027, 2, 9), date(2027, 2, 10));
    let later = once("B", 10_000, third);
    let same_day = once("A", 10_000, third);
    let earlier = once("C", 10_000, second);
    let answer = project(&planning(vec![
        later.clone(),
        same_day.clone(),
        earlier.clone(),
    ]));
    assert_eq!(
        low(&answer).causes,
        [
            cause(&earlier, second),
            cause(&same_day, third),
            cause(&later, third)
        ]
    );
}

/// 100 every Friday: five in April, four in February and in March. A month comes off at once, so
/// it is one cause.
#[test]
fn a_weekly_budget_is_one_cause_a_month() {
    let food = CategoryId::new();
    let groceries = ItemInput {
        category: Some(food),
        ..budget(stored(
            "Groceries",
            usd(10_000),
            super::every(1, IntervalUnit::Weeks, date(2027, 1, 1)),
        ))
    };
    let answer = project(&ForecastInput {
        category_spent: vec![spent(food, 25_000)],
        ..planning(vec![groceries.clone()])
    });
    let month = |day, amount: Money| super::cause_of(&groceries, day, amount);
    assert_eq!(
        low(&answer).causes,
        [
            month(date(2027, 4, 1), usd(50_000)),
            month(date(2027, 2, 1), usd(40_000)),
            month(date(2027, 3, 1), usd(40_000))
        ]
    );
}
