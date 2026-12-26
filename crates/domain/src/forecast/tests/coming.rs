//! What is coming, by date, against the forecast it is read from. Worked by hand as of 15 November
//! 2026, and over random households.

use std::collections::{BTreeMap, BTreeSet};

use jiff::ToSpan;
use jiff::civil::{Date, date};
use proptest::prelude::{prop_assert, prop_assert_eq, prop_assume};
use proptest::proptest;

use super::projection_properties::paid_early;
use super::{
    AS_OF, budget, every, goal, household, hypothetical, inflow, monthly, one_off, paid_on, usd,
};
use crate::forecast::{
    COMING_MAX_DATES, Coming, ComingError, ComingKind, ForecastInput, ItemInput, LineSource,
    ReceivedTransaction, coming_through, compute_cash_projection, compute_coming, compute_forecast,
};
use crate::ids::{CategoryId, PlannedItemId, TransactionId};
use crate::plan::{CalendarMonth, IntervalUnit, PlanDirection, PlanSchedule, SettlementKind};

fn with(items: Vec<ItemInput>) -> ForecastInput {
    ForecastInput {
        items,
        ..household()
    }
}

/// Each date through `through`: the item's name, the day, what is still due and whether it is late.
fn dates(input: &ForecastInput, through: Date) -> Vec<(String, Date, i64, bool)> {
    let coming = compute_coming(input, through).unwrap();
    let dates = coming.dates.into_iter();
    dates
        .map(|one| (one.name, one.on, one.still_due.minor_units, one.is_late))
        .collect()
}

fn to_come(name: &str, on: Date, minor: i64) -> (String, Date, i64, bool) {
    (name.to_owned(), on, minor, false)
}

#[test]
fn a_bill_on_the_31st_falls_on_each_months_last_day() {
    let rent = monthly("Rent", usd(900), date(2026, 1, 31), CategoryId::new());
    let input = ForecastInput {
        spent_transactions: vec![paid_on(
            rent.category.unwrap(),
            usd(900),
            date(2026, 10, 31),
        )],
        ..with(vec![rent])
    };
    assert_eq!(
        dates(&input, date(2027, 2, 28)),
        [
            to_come("Rent", date(2026, 11, 30), 900),
            to_come("Rent", date(2026, 12, 31), 900),
            to_come("Rent", date(2027, 1, 31), 900),
            to_come("Rent", date(2027, 2, 28), 900),
        ]
    );
}

/// The roof was due on the 3rd and nothing paid it; the fence of August is too old for the forecast
/// to count, and the insurance of the 5th is paid.
#[test]
fn a_past_one_off_is_late_until_it_is_paid() {
    let (roof, fence, cover) = (CategoryId::new(), CategoryId::new(), CategoryId::new());
    let input = ForecastInput {
        spent_transactions: vec![paid_on(cover, usd(80), date(2026, 11, 5))],
        ..with(vec![
            one_off("Roof", usd(500), date(2026, 11, 3), roof),
            one_off("Fence", usd(300), date(2026, 8, 3), fence),
            one_off("Insurance", usd(80), date(2026, 11, 5), cover),
            one_off("Boiler", usd(700), date(2026, 11, 15), CategoryId::new()),
        ])
    };
    assert_eq!(
        dates(&input, AS_OF),
        [
            ("Roof".to_owned(), date(2026, 11, 3), 500, true),
            to_come("Boiler", AS_OF, 700),
        ]
    );
}

#[test]
fn what_is_settled_paid_early_or_arrived_early_is_left_out() {
    let (home, phone, pay) = (CategoryId::new(), CategoryId::new(), CategoryId::new());
    let november: CalendarMonth = "2026-11".parse().unwrap();
    let settled = ItemInput {
        settled: BTreeMap::from([(november, SettlementKind::Skipped)]),
        ..one_off("Rent", usd(900), date(2026, 11, 20), home)
    };
    let input = ForecastInput {
        spent_transactions: vec![paid_on(phone, usd(40), date(2026, 11, 14))],
        received_transactions: vec![ReceivedTransaction {
            transaction: TransactionId::new(),
            category: pay,
            currency: usd(0).currency,
            posted_on: date(2026, 11, 13),
            received_minor: 2_000,
            possible_duplicate: false,
        }],
        ..with(vec![
            settled,
            one_off("Phone", usd(40), date(2026, 11, 18), phone),
            inflow(monthly("Salary", usd(2_000), date(2026, 11, 17), pay)),
        ])
    };
    assert_eq!(
        dates(&input, date(2026, 12, 31)),
        [to_come("Salary", date(2026, 12, 17), 2_000)]
    );
}

/// Last month's bill says nothing before the household's first transaction, as in the forecast;
/// this month's is listed all the same.
#[test]
fn last_months_bill_before_the_first_transaction_isnt_listed() {
    let due = |name, on| one_off(name, usd(10), on, CategoryId::new());
    let from = |first| ForecastInput {
        earliest_transaction: Some(first),
        ..with(vec![
            due("Day before", date(2026, 10, 9)),
            due("Same day", date(2026, 10, 10)),
            due("This month", date(2026, 11, 5)),
        ])
    };
    let late = |name: &str, on| (name.to_owned(), on, 10, true);
    assert_eq!(
        dates(&from(date(2026, 10, 10)), AS_OF),
        [
            late("Same day", date(2026, 10, 10)),
            late("This month", date(2026, 11, 5)),
        ]
    );
    assert_eq!(
        dates(&from(date(2026, 11, 10)), AS_OF),
        [late("This month", date(2026, 11, 5))]
    );
}

/// One month from 31 January ends with February, whose last day the forecast counts for money out
/// only. `through` that day lists both.
#[test]
fn a_months_end_lists_income_that_the_forecasts_window_leaves_out() {
    let (today, last) = (date(2027, 1, 31), date(2027, 2, 28));
    let input = ForecastInput {
        today,
        as_of: today,
        horizon_months: 1,
        include_income: true,
        ..with(vec![
            monthly("Rent", usd(900), last, CategoryId::new()),
            inflow(monthly("Salary", usd(2_000), last, CategoryId::new())),
        ])
    };
    let forecast = compute_forecast(&input).unwrap();
    assert_eq!(forecast.end_exclusive, date(2027, 3, 1));

    let mut found = dates(&input, last);
    found.sort_unstable();
    assert_eq!(
        found,
        [to_come("Rent", last, 900), to_come("Salary", last, 2_000)]
    );
    let lines = forecast.items.iter();
    let lines: Vec<_> = lines.map(|line| (line.name.as_str(), line.gross)).collect();
    assert_eq!(lines, [("Rent", usd(900))], "the salary has no line");
}

#[test]
fn kinds_say_what_a_date_is_of() {
    let one = CategoryId::new;
    let day = date(2026, 11, 20);
    let input = with(vec![
        monthly("Rent", usd(1), day, one()),
        inflow(monthly("Salary", usd(1), day, one())),
        one_off("Roof", usd(1), day, one()),
        inflow(one_off("Refund", usd(1), day, one())),
        budget(monthly("Food", usd(1), day, one())),
        hypothetical(0, monthly("Imagined", usd(1), day, one())),
    ]);
    let found = compute_coming(&input, day).unwrap().dates.into_iter();
    let found: BTreeMap<_, _> = found
        .map(|one| (one.name, (one.kind, one.direction)))
        .collect();
    let (out, into) = (PlanDirection::Outflow, PlanDirection::Inflow);
    let expected = [
        ("Rent", (ComingKind::Bill, out)),
        ("Salary", (ComingKind::Income, into)),
        ("Roof", (ComingKind::OneOff, out)),
        ("Refund", (ComingKind::OneOff, into)),
    ];
    let expected = expected.map(|(name, is)| (name.to_owned(), is));
    assert_eq!(found, BTreeMap::from(expected));
}

/// The car is overdue, the trip half spent, the bike has all of its money and the house is due
/// after the last day.
#[test]
fn goals_due_by_the_last_day_say_what_is_missing() {
    let start = date(2026, 1, 1);
    let input = with(vec![
        goal("House", usd(9_000), start, date(2027, 1, 2), 0),
        goal("Trip", usd(600), start, date(2027, 1, 1), 300),
        goal("Car", usd(500), start, date(2026, 11, 1), 100),
        goal("Bike", usd(200), start, date(2026, 12, 1), 200),
    ]);
    let coming = compute_coming(&input, date(2027, 1, 1)).unwrap();
    assert_eq!(coming.dates, []);
    let goals = coming.goals.into_iter();
    let goals: Vec<_> = goals
        .map(|one| (one.name, one.due_on, one.target, one.missing))
        .collect();
    assert_eq!(
        goals,
        [
            ("Car".to_owned(), date(2026, 11, 1), usd(500), usd(400)),
            ("Trip".to_owned(), date(2027, 1, 1), usd(600), usd(300)),
        ]
    );
}

#[test]
fn more_dates_than_an_answer_holds_are_refused() {
    let daily = |_| ItemInput {
        category: Some(CategoryId::new()),
        ..super::stored("Daily", usd(1), every(1, IntervalUnit::Days, AS_OF))
    };
    // 100 days of 100 items are as many as fit.
    let input = with((0..100).map(daily).collect());
    let last = AS_OF.checked_add(99.days()).unwrap();
    let all = compute_coming(&input, last).unwrap();
    assert_eq!(all.dates.len(), COMING_MAX_DATES);
    assert_eq!(
        compute_coming(&input, last.tomorrow().unwrap()),
        Err(ComingError::TooManyDates)
    );
}

/// Each item's dates to come and late ones, in minor units, without what comes to nothing.
type Sums = BTreeMap<PlannedItemId, (i128, i128)>;

fn without_nothing(mut sums: Sums) -> Sums {
    sums.retain(|_, sum| *sum != (0, 0));
    sums
}

fn sums(coming: &Coming) -> Sums {
    let mut sums = Sums::new();
    for one in &coming.dates {
        let sum = sums.entry(one.item).or_default();
        let due = i128::from(one.still_due.minor_units);
        if one.is_late {
            sum.1 += due;
        } else {
            sum.0 += due;
        }
    }
    without_nothing(sums)
}

fn id_of(source: LineSource) -> Option<PlannedItemId> {
    match source {
        LineSource::PlannedItem { id } => Some(id),
        LineSource::Hypothetical { .. } => None,
    }
}

/// The stored items that are bills, income or one-offs.
fn dated(input: &ForecastInput) -> BTreeSet<PlannedItemId> {
    let is_dated = |item: &&ItemInput| match item.schedule {
        PlanSchedule::Goal { .. } => false,
        PlanSchedule::OneOff { .. } => true,
        PlanSchedule::Recurring { .. } => item.spending != Some(crate::plan::PlanSpending::Budget),
    };
    let items = input.items.iter().filter(is_dated);
    items.filter_map(|item| id_of(item.source)).collect()
}

proptest! {
    /// Over the forecast's own window, each item's dates to come add up to its lines' `gross` and
    /// its late ones to `unpaid`, and a goal due in it misses what its line counts.
    #[test]
    fn the_dates_add_up_to_the_forecasts_lines(input in paid_early(), horizon_months in 1_u8..=12) {
        let input = ForecastInput { horizon_months, ..input };
        let forecast = compute_forecast(&input).unwrap();
        let through = forecast.end_exclusive.yesterday().unwrap();
        let coming = compute_coming(&input, through).unwrap();

        let stored = dated(&input);
        let mut lines = Sums::new();
        let mut goals = BTreeMap::new();
        for line in &forecast.items {
            let Some(id) = id_of(line.source) else { continue };
            if stored.contains(&id) {
                let sum = lines.entry(id).or_default();
                sum.0 += i128::from(line.gross.minor_units);
                sum.1 += i128::from(line.unpaid.minor_units);
            }
            if let Some(goal) = line.goal.as_ref().filter(|goal| goal.due_on <= through) {
                goals.insert(id, (goal.target, line.counted));
            }
        }
        // On a month's last day the forecast stops counting income a day before outflows.
        let income_until = input.as_of.checked_add(i64::from(horizon_months).months()).unwrap();
        let mut same = coming.clone();
        same.dates
            .retain(|one| one.direction == PlanDirection::Outflow || one.on < income_until);
        prop_assert_eq!(sums(&same), without_nothing(lines));

        let missing = coming.goals.iter().map(|one| (one.item, (one.target, one.missing)));
        prop_assert_eq!(missing.collect::<BTreeMap<_, _>>(), goals);
        prop_assert!(coming.dates.iter().all(|one| one.is_late == (one.on < input.as_of)));
        prop_assert!(coming.dates.is_sorted_by_key(|one| (one.on, one.item)));
    }

    /// Asking for fewer days answers the first of the same dates, and by default those of the
    /// cash projection.
    #[test]
    fn a_shorter_answer_holds_the_first_of_a_longer_one(input in paid_early(), days in 0_i64..100) {
        let through = input.as_of.checked_add(days.days()).unwrap();
        let shorter = compute_coming(&input, through).unwrap();
        let mut longer = compute_coming(&input, through.checked_add(3.months()).unwrap()).unwrap();
        longer.dates.retain(|one| one.on <= through);
        prop_assert_eq!(shorter.dates, longer.dates);

        let projection = compute_cash_projection(&input);
        prop_assume!(projection.is_ok());
        prop_assert_eq!(coming_through(input.as_of), projection.unwrap().through);
    }
}
