//! Random households: the cash projection must agree with the forecast and with free money, which
//! are read beside it, and find its own low point.

use jiff::civil::Date;
use proptest::prelude::{Strategy, prop_assert, prop_assert_eq, prop_assume};
use proptest::proptest;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;

use super::properties::input;
use crate::forecast::{
    CashProjection, Forecast, ForecastInput, FreeMoney, ItemInput, LineSource, ProjectedDay,
    compute_cash_projection, compute_forecast, compute_free_money,
};
use crate::money::{Currency, Money};
use crate::plan::{CalendarMonth, PlanDirection, PlanSchedule, PlanSpending, PlanTier};

fn wide(money: Money) -> i128 {
    i128::from(money.minor_units)
}

fn is_goal(item: &ItemInput) -> bool {
    matches!(item.schedule, PlanSchedule::Goal { .. })
}

/// The forecast over the projection's window, with income.
fn forecast(input: &ForecastInput) -> Forecast {
    compute_forecast(&ForecastInput {
        horizon_months: 3,
        include_income: true,
        ..input.clone()
    })
    .unwrap()
}

fn days(projection: &CashProjection, currency: Currency) -> &[ProjectedDay] {
    projection
        .currencies
        .iter()
        .find(|row| row.currency == currency)
        .map_or(&[], |row| &row.days)
}

/// A household whose window is the forecast's: from the 29th on, the forecast may look a day
/// further.
fn same_window() -> impl Strategy<Value = ForecastInput> {
    input().prop_filter("a day every month has", |input| input.as_of.day() <= 28)
}

/// What essentials and flexible budgets still need is all needed this month, by free money and
/// by the projection alike; bills are held back on their own dates, so they aren't here.
fn budgets_and_goals() -> impl Strategy<Value = ForecastInput> {
    input().prop_map(|input| {
        let items = input
            .items
            .iter()
            .filter(|item| {
                let budget = item.spending == Some(PlanSpending::Budget)
                    && matches!(item.schedule, PlanSchedule::Recurring { .. })
                    && matches!(item.source, LineSource::PlannedItem { .. })
                    && matches!(item.tier, Some(PlanTier::Essentials | PlanTier::Flexible));
                budget || is_goal(item)
            })
            .cloned()
            .collect();
        ForecastInput { items, ..input }
    })
}

proptest! {
    /// Goals too: the forecast's month end leaves them out, so what the line set aside by then
    /// goes back in.
    #[test]
    fn month_ends_match_the_forecasts_projected_cash(input in same_window()) {
        let forecast = forecast(&input);
        let projection = compute_cash_projection(&input).unwrap();
        for month in &forecast.months {
            for line in &month.lines {
                let days = days(&projection, line.currency);
                let until = days
                    .iter()
                    .take_while(|day| CalendarMonth::of(day.on).unwrap() <= month.month);
                let set_aside: i128 = until.clone().map(|day| wide(day.set_aside)).sum();
                let Some(last) = until.last() else {
                    prop_assert!(days.is_empty(), "every month has a last day");
                    continue;
                };
                prop_assert_eq!(wide(last.projected) + set_aside, wide(line.projected_cash));
            }
        }
        prop_assert_eq!(projection.currencies.len(), forecast.totals.len(), "a row each");
    }

    #[test]
    fn today_matches_free_money(input in budgets_and_goals()) {
        let free: FreeMoney = compute_free_money(&input).unwrap();
        let projection = compute_cash_projection(&input).unwrap();
        for row in &free.currencies {
            let first = days(&projection, row.currency).first();
            prop_assert_eq!(first.is_none(), row.free_money.is_none(), "blocked alike");
            let Some(first) = first else { continue };
            let expected = wide(row.cash_available)
                - wide(row.still_need.essentials)
                - wide(row.still_need.flexible)
                - wide(row.set_aside);
            prop_assert_eq!(wide(first.projected), expected);
        }
    }

    #[test]
    fn the_low_point_is_the_minimum(input in input()) {
        let projection = compute_cash_projection(&input).unwrap();
        prop_assume!(!projection.currencies.is_empty());
        for row in &projection.currencies {
            let lowest = row.days.iter().map(|day| day.projected.minor_units).min();
            prop_assert_eq!(
                row.low_point.as_ref().map(|low| low.projected.minor_units),
                lowest
            );
            let Some(low) = &row.low_point else { continue };
            let earliest = row.days.iter().find(|day| Some(day.projected.minor_units) == lowest);
            prop_assert_eq!(Some(low.on), earliest.map(|day| day.on), "the earliest such day");
            prop_assert!(low.causes.len() <= 3);
            let named: i128 = low.causes.iter().map(|cause| wide(cause.amount)).sum();
            prop_assert!(
                low.on == projection.as_of
                    || earliest.is_some_and(|day| named <= wide(day.outflows)),
                "the causes are among that day's outflows"
            );
        }
    }

    /// Each day follows from the one before by its own flows, and none is missing.
    #[test]
    fn the_line_explains_itself(input in input()) {
        let projection = compute_cash_projection(&input).unwrap();
        for row in projection.currencies.iter().filter(|row| !row.days.is_empty()) {
            let dates: Vec<Date> = row.days.iter().map(|day| day.on).collect();
            prop_assert_eq!(dates.first(), Some(&projection.as_of));
            prop_assert_eq!(dates.last(), Some(&projection.through));
            for pair in row.days.windows(2) {
                let [before, day] = pair else { panic!("windows of two") };
                prop_assert_eq!(before.on.tomorrow().unwrap(), day.on, "a point a day");
                prop_assert_eq!(
                    wide(before.projected) - wide(day.outflows) - wide(day.set_aside)
                        + wide(day.inflows),
                    wide(day.projected)
                );
            }
        }
    }
}

/// The generators make the cases the properties are there for.
#[test]
fn projected_households_cover_the_cases() {
    let mut runner = TestRunner::deterministic();
    let (same_window, budgets) = (same_window(), budgets_and_goals());
    let (mut bills, mut income, mut spending, mut goals) = (0, 0, 0, 0);
    for _ in 0..512 {
        let input = same_window.new_tree(&mut runner).unwrap().current();
        let projection = compute_cash_projection(&input).unwrap();
        let mut later = projection
            .currencies
            .iter()
            .flat_map(|row| row.days.iter().skip(1));
        bills += usize::from(later.clone().any(|day| day.outflows.minor_units > 0));
        income += usize::from(later.any(|day| day.inflows.minor_units > 0));

        let input = budgets.new_tree(&mut runner).unwrap().current();
        let free = compute_free_money(&input).unwrap();
        let answered = || {
            free.currencies
                .iter()
                .filter(|row| row.free_money.is_some())
        };
        spending += usize::from(answered().any(|row| row.still_need.total.minor_units > 0));
        goals += usize::from(answered().any(|row| row.set_aside.minor_units > 0));
        assert!(
            input
                .items
                .iter()
                .all(|item| item.direction == PlanDirection::Outflow),
            "no income among budgets and goals"
        );
    }
    for (name, count) in [
        ("later outflows", bills),
        ("later income", income),
        ("budgets still needed", spending),
        ("goals set aside", goals),
    ] {
        assert!(count >= 10, "{name}: {count} of 512");
    }
}
