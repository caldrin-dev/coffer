//! Random households: the cash projection must agree with the forecast and with free money, which
//! are read beside it, and find its own low point and what caused it.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use jiff::ToSpan;
use jiff::civil::Date;
use proptest::collection;
use proptest::prelude::{Strategy, any, prop_assert, prop_assert_eq, prop_assume};
use proptest::proptest;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;

use super::properties::{MAX_AMOUNT, input};
use super::{inflow, one_off, usd};
use crate::accounts::{BelongsTo, LiquidityClass};
use crate::forecast::reduction::{ItemAdjustment, is_stored_budget, reduce};
use crate::forecast::settled::is_settled;
use crate::forecast::{
    CashProjection, CurrencyProjection, Forecast, ForecastInput, FreeMoney, ItemInput, LineSource,
    LowPoint, LowPointCause, ProjectedDay, ReceivedTransaction, compute_cash_projection,
    compute_forecast, compute_free_money,
};
use crate::ids::{CategoryId, TransactionId};
use crate::money::{Currency, Money};
use crate::plan::{
    CalendarMonth, PlanDirection, PlanSchedule, PlanSpending, PlanTier, goal_set_aside,
};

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

/// Whether income in `currency` has an account to land in.
fn has_cash_account(input: &ForecastInput, currency: Currency) -> bool {
    input.accounts.iter().any(|account| {
        account.currency == currency
            && account.liquidity == LiquidityClass::Cash
            && account.belongs_to == BelongsTo::Household
            && account.include_in_forecast
            && !account.closed
    })
}

/// The day after `month`'s last.
fn end_of(month: CalendarMonth) -> Date {
    month.next().first_day()
}

/// What `currency`'s budgets plan after `through` in its month: the line has the whole month from
/// its first day, and an answer that stops on `through` doesn't.
fn budgets_after(input: &ForecastInput, currency: Currency, through: Date) -> i128 {
    let rest = through.tomorrow().unwrap()..end_of(CalendarMonth::of(through).unwrap());
    input
        .items
        .iter()
        .filter(|item| is_stored_budget(item) && item.amount.currency == currency)
        .map(|item| {
            let dates = item.occurrences(rest.start, rest.end);
            wide(item.amount) * i128::try_from(dates.len()).unwrap()
        })
        .sum()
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

/// Outflows of every kind, all must pay, and goals: free money holds back each one due in its
/// window, late, paid early or neither.
fn must_pay_and_goals() -> impl Strategy<Value = ForecastInput> {
    input().prop_map(|input| {
        let items = input
            .items
            .iter()
            .filter(|item| item.direction == PlanDirection::Outflow)
            .map(|item| ItemInput {
                tier: if is_goal(item) {
                    item.tier
                } else {
                    Some(PlanTier::MustPay)
                },
                ..item.clone()
            })
            .collect();
        ForecastInput { items, ..input }
    })
}

/// Any household, and half of the time one with a large income in the next weeks and a larger
/// bill after it, so that the line often peaks above the cash it starts from.
fn rising_and_falling() -> impl Strategy<Value = ForecastInput> {
    (input(), any::<bool>(), 1_i64..40, 1_i64..40).prop_map(|(mut input, rises, paid, due)| {
        if rises {
            let paid_on = input.as_of.checked_add(paid.days()).unwrap();
            let due_on = paid_on.checked_add(due.days()).unwrap();
            let once = |amount, on| one_off("Item", usd(amount), on, CategoryId::new());
            input.items.push(inflow(once(4 * MAX_AMOUNT, paid_on)));
            input.items.push(once(8 * MAX_AMOUNT, due_on));
        }
        input
    })
}

/// Any household, and deposits for some of its income of the week after `as_of`.
pub(super) fn paid_early() -> impl Strategy<Value = ForecastInput> {
    let deposits = collection::vec((0_i64..8, any::<bool>()), 12);
    (input(), deposits).prop_map(|(mut input, deposits)| {
        for (item, (days, came)) in input.items.iter().zip(deposits) {
            let week = (input.as_of, input.as_of.checked_add(8.days()).unwrap());
            let due = item.occurrences(week.0, week.1).first().copied();
            if let (true, PlanDirection::Inflow, Some(on), Some(category)) =
                (came, item.direction, due, item.category)
            {
                input.received_transactions.push(ReceivedTransaction {
                    transaction: TransactionId::new(),
                    category,
                    currency: item.amount.currency,
                    posted_on: on.checked_sub(days.days()).unwrap().min(input.as_of),
                    received_minor: item.amount.minor_units,
                    possible_duplicate: false,
                });
            }
        }
        input
    })
}

/// The last peak before the low point: the latest day of the highest cash, if it is above the cash
/// the line starts from.
fn peak(row: &CurrencyProjection, low: &LowPoint) -> Option<Date> {
    let first = row.days.first().unwrap();
    let opening = wide(first.projected) + wide(first.outflows) + wide(first.set_aside);
    let before = || row.days.iter().filter(|day| day.on < low.on);
    let highest = before().map(|day| wide(day.projected)).max()?;
    (highest > opening).then(|| {
        before()
            .rfind(|day| wide(day.projected) == highest)
            .unwrap()
            .on
    })
}

/// All that `item` took off the line after `peak`, or from the start, through `low`: each date and
/// amount.
fn taken_off(
    item: &ItemInput,
    adjustment: &ItemAdjustment,
    as_of: Date,
    peak: Option<Date>,
    low: Date,
) -> Vec<(Date, i128)> {
    let since = |on: Date| on <= low && peak.is_none_or(|peak| on > peak);
    let amount = wide(item.amount);
    match item.schedule {
        PlanSchedule::Goal {
            completed: true, ..
        } => Vec::new(),
        PlanSchedule::Goal {
            start_on, due_on, ..
        } => {
            let need = |on| {
                i128::from(goal_set_aside(
                    item.amount.minor_units,
                    item.goal_spent_minor,
                    &adjustment.moves.draws,
                    start_on,
                    due_on,
                    on,
                ))
            };
            vec![(low, need(low) - peak.map_or(0, need))]
        }
        _ if is_stored_budget(item) => {
            let mut found = Vec::new();
            let mut month = CalendarMonth::of(as_of).unwrap();
            while month.first_day() <= low {
                let planned = amount * i128::try_from(item.occurrences_in(month).len()).unwrap();
                let first = month.first_day();
                if first > as_of {
                    found.push((first, planned));
                } else {
                    let left = planned - adjustment.reduced_by + adjustment.covered;
                    found.push((as_of, left));
                }
                month = month.next();
            }
            found.retain(|&(on, _)| since(on));
            found
        }
        _ => {
            let next_month = end_of(CalendarMonth::of(as_of).unwrap());
            let late = adjustment
                .payments
                .iter()
                .filter(|row| row.on < as_of && row.paid_by.is_none() && !row.before_history)
                .map(|row| (row.on, wide(row.amount)));
            let due = item
                .occurrences(as_of, low.tomorrow().unwrap().max(next_month))
                .into_iter()
                .filter(|on| !is_settled(item, *on) && !adjustment.paid_ahead.contains(on))
                .map(|on| (on, amount));
            let mut found: Vec<(Date, i128)> = late.chain(due).collect();
            // This month's covers: the first date needs what was added, the last ones gave.
            let of_month = |on: Date| on >= as_of.first_of_month() && on < next_month;
            let mut given = (-adjustment.covered).max(0);
            for (_, needed) in found.iter_mut().rev().filter(|(on, _)| of_month(*on)) {
                let taken = given.min(*needed);
                *needed -= taken;
                given -= taken;
            }
            if let Some((_, needed)) = found.iter_mut().find(|(on, _)| of_month(*on)) {
                *needed += adjustment.covered.max(0);
            }
            found.retain(|&(on, _)| since(on.max(as_of)));
            found
        }
    }
}

/// The causes of `low`, worked out from the plan and the line alone.
fn expected_causes(
    input: &ForecastInput,
    projection: &CashProjection,
    row: &CurrencyProjection,
    low: &LowPoint,
) -> Vec<LowPointCause> {
    let peak = peak(row, low);
    let until = projection.through.tomorrow().unwrap();
    let reduction = reduce(input, until, projection.as_of).unwrap();
    let mut found: Vec<LowPointCause> = input
        .items
        .iter()
        .zip(&reduction.by_item)
        .filter(|(item, _)| {
            item.direction == PlanDirection::Outflow && item.amount.currency == row.currency
        })
        .flat_map(|(item, adjustment)| {
            taken_off(item, adjustment, projection.as_of, peak, low.on)
                .into_iter()
                .filter(|&(_, amount)| amount > 0)
                .map(|(on, amount)| LowPointCause {
                    source: item.source,
                    name: item.name.clone(),
                    on,
                    amount: Money {
                        minor_units: i64::try_from(amount).unwrap(),
                        currency: row.currency,
                    },
                })
        })
        .collect();
    found.sort_by_key(|cause| (Reverse(cause.amount.minor_units), cause.on));
    found.truncate(3);
    found
}

proptest! {
    /// On any day. Goals too: the forecast's month end leaves them out, so what the line set aside
    /// by then goes back in. The last month stops on `through` for both up to the 28th, and the
    /// line then also holds the budgets dated after it; from the 29th the forecast may look a day
    /// further, so only whole months compare. The forecast counts income in a currency held only
    /// on a card and the line doesn't, so all of it so far goes back in.
    #[test]
    fn month_ends_match_the_forecasts_projected_cash(input in paid_early()) {
        let forecast = forecast(&input);
        let projection = compute_cash_projection(&input).unwrap();
        let through = projection.through;
        let mut nowhere_to_land: BTreeMap<Currency, i128> = BTreeMap::new();
        for month in &forecast.months {
            for line in &month.lines {
                if !has_cash_account(&input, line.currency) {
                    *nowhere_to_land.entry(line.currency).or_default() += wide(line.inflows);
                }
            }
            let last = end_of(month.month).yesterday().unwrap();
            if last > through && input.as_of.day() > 28 {
                continue;
            }
            for line in &month.lines {
                let days = days(&projection, line.currency);
                let until = days.iter().take_while(|day| day.on <= last);
                let set_aside: i128 = until.clone().map(|day| wide(day.set_aside)).sum();
                let Some(end) = until.last() else {
                    prop_assert!(days.is_empty(), "every month has a last day");
                    continue;
                };
                let later = if last > through {
                    budgets_after(&input, line.currency, through)
                } else {
                    0
                };
                let left_out = nowhere_to_land.get(&line.currency).copied().unwrap_or_default();
                if left_out != 0 {
                    prop_assert!(days.iter().all(|day| day.inflows.minor_units == 0));
                }
                prop_assert_eq!(
                    wide(end.projected) + set_aside + later + left_out,
                    wide(line.projected_cash)
                );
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

    /// With only must pay outflows and goals, the line on the must pay window's last day, plus
    /// what goals set aside since today, is the cash less all that free money holds back, and less
    /// the rest of that month's budgets.
    #[test]
    fn the_must_pay_window_matches_free_money(input in must_pay_and_goals()) {
        let free = compute_free_money(&input).unwrap();
        let projection = compute_cash_projection(&input).unwrap();
        for row in &free.currencies {
            let found = projection
                .currencies
                .iter()
                .find(|line| line.currency == row.currency)
                .unwrap();
            prop_assert_eq!(found.low_point.is_none(), row.free_money.is_none(), "blocked alike");
            prop_assert_eq!(found.emergency_fund_target, row.emergency_fund_target);
            let window = || found.days.iter().filter(|day| day.on <= free.must_pay_through);
            let Some(last) = window().next_back() else { continue };
            let since: i128 = window().skip(1).map(|day| wide(day.set_aside)).sum();
            prop_assert_eq!(
                wide(last.projected) + since,
                wide(row.cash_available)
                    - wide(row.still_need.total)
                    - wide(row.set_aside)
                    - budgets_after(&input, row.currency, free.must_pay_through)
            );
        }
    }

    #[test]
    fn the_low_point_is_the_minimum_with_its_causes(input in rising_and_falling()) {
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
            prop_assert_eq!(&low.causes, &expected_causes(&input, &projection, row, low));
            let first = row.days.first().unwrap();
            let lowered = low.on > projection.as_of
                || wide(first.outflows) + wide(first.set_aside) > 0;
            prop_assert_eq!(low.causes.is_empty(), !lowered, "no cause only when nothing fell");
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
    let (households, budgets) = (rising_and_falling(), budgets_and_goals());
    let (mut bills, mut income, mut spending, mut goals) = (0, 0, 0, 0);
    let (mut from_a_peak, mut late, mut after_window) = (0, 0, 0);
    for _ in 0..512 {
        let input = households.new_tree(&mut runner).unwrap().current();
        let projection = compute_cash_projection(&input).unwrap();
        let mut later = projection
            .currencies
            .iter()
            .flat_map(|row| row.days.iter().skip(1));
        bills += usize::from(later.clone().any(|day| day.outflows.minor_units > 0));
        income += usize::from(later.any(|day| day.inflows.minor_units > 0));
        for row in &projection.currencies {
            let Some(low) = &row.low_point else { continue };
            from_a_peak += usize::from(peak(row, low).is_some());
            late += usize::from(low.causes.iter().any(|cause| cause.on < projection.as_of));
            after_window +=
                usize::from(budgets_after(&input, row.currency, projection.through) > 0);
        }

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
        ("a low point after a peak", from_a_peak),
        ("a late bill among the causes", late),
        ("budgets dated after the window", after_window),
    ] {
        assert!(count >= 10, "{name}: {count} of 512");
    }
}
