//! Random incomes and deposits: what arrived never counts again, no deposit is two pays, and what
//! nothing matched is said.

use std::collections::BTreeSet;

use jiff::ToSpan;
use jiff::civil::{Date, date};
use proptest::collection;
use proptest::prelude::{Just, Strategy, any, prop_assert, prop_assert_eq, prop_oneof};
use proptest::proptest;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;

use super::{arrived, earning, received, weekly};
use crate::forecast::tests::{every, inflow, one_off, stored, usd};
use crate::forecast::{
    Caution, ForecastInput, ItemInput, ReceivedTransaction, compute_cash_projection,
    compute_forecast,
};
use crate::ids::CategoryId;
use crate::plan::{IntervalUnit, PlanSchedule};

const TODAY: Date = date(2027, 1, 23);

fn after(day: Date, days: i64) -> Date {
    day.checked_add(days.days()).unwrap()
}

/// The dates `item` falls on after `TODAY`, over the week a deposit can be early for.
fn due_soon_dates(item: &ItemInput) -> Vec<Date> {
    item.occurrences(after(TODAY, 1), after(TODAY, 8))
}

/// Incomes of every rhythm and deposits around their amounts and dates, in two categories.
fn households() -> impl Strategy<Value = ForecastInput> {
    let categories = [CategoryId::new(), CategoryId::new()];
    let schedule = prop_oneof![
        (0_i64..7).prop_map(|on| every(1, IntervalUnit::Weeks, after(TODAY, on - 70))),
        (0_i64..14).prop_map(|on| every(2, IntervalUnit::Weeks, after(TODAY, on - 70))),
        (0_i64..31).prop_map(|on| every(1, IntervalUnit::Months, after(TODAY, on - 90))),
        (-20_i64..20).prop_map(|on| PlanSchedule::OneOff {
            on: after(TODAY, on)
        }),
    ];
    let item =
        (schedule, 1_i64..5, 0_usize..2).prop_map(move |(schedule, size, category)| ItemInput {
            category: Some(categories[category]),
            ..inflow(stored("Salary", usd(size * 1_000), schedule))
        });
    let row = (
        0_i64..45,
        700_i64..6_000,
        0_usize..2,
        any::<bool>(),
        0_u8..8,
    )
        .prop_map(move |(days, minor, category, round, kind)| {
            let minor = if round { minor / 1_000 * 1_000 } else { minor };
            let signed = if kind == 0 { -minor } else { minor };
            ReceivedTransaction {
                possible_duplicate: kind == 1,
                ..received(categories[category], usd(signed), after(TODAY, -days))
            }
        });
    (collection::vec(item, 1..5), collection::vec(row, 0..12))
        .prop_map(|(items, rows)| earning(TODAY, items, rows))
}

/// One pay every other week or every month, and how many days after its date each one comes, less
/// than half way to the next.
fn steady_pay() -> impl Strategy<Value = (ItemInput, Vec<i64>)> {
    let category = CategoryId::new();
    let item = prop_oneof![
        (0_i64..14).prop_map(move |on| weekly(2, category, after(TODAY, on - 140))),
        (0_i64..31).prop_map(move |on| ItemInput {
            schedule: every(1, IntervalUnit::Months, after(TODAY, on - 140)),
            ..weekly(1, category, TODAY)
        }),
        Just(inflow(one_off(
            "Salary",
            usd(super::PAY),
            after(TODAY, 3),
            category
        ))),
    ];
    (item, collection::vec(-6_i64..7, 16))
}

proptest! {
    /// Each occurrence is in the cash or on the line, never both, and one transaction is one pay.
    /// What the answer still counts within the week is always said.
    #[test]
    fn nothing_counts_twice_unsaid(input in households()) {
        let forecast = compute_forecast(&input).unwrap();
        let projection = compute_cash_projection(&input).unwrap();
        let mut used = BTreeSet::new();
        let mut line = 0;
        for item in &input.items {
            let listed = forecast.items.iter().find(|line| line.source == item.source);
            let payments = listed.map_or(&[][..], |line| &line.payments);
            let mut came = BTreeSet::new();
            for payment in payments {
                let paid_by = payment.paid_by.unwrap();
                prop_assert!(used.insert(paid_by.transaction), "a deposit was two pays");
                prop_assert!(came.insert(payment.on), "one pay was listed twice");
                let row = input
                    .received_transactions
                    .iter()
                    .find(|row| row.transaction == paid_by.transaction)
                    .unwrap();
                prop_assert!(Some(row.category) == item.category, "another category's deposit");
                prop_assert!(!row.possible_duplicate, "a possible duplicate was a pay");
                prop_assert!(
                    row.received_minor * 10 >= item.amount.minor_units * 9,
                    "a deposit too small was a pay"
                );
                prop_assert!(after(row.posted_on, 7) >= payment.on, "more than a week early");
            }
            let window = item.occurrences(after(TODAY, 1), after(projection.through, 1));
            let still = window.iter().filter(|on| !came.contains(on)).count();
            prop_assert_eq!(listed.map_or(0, |line| line.occurrences), u32::try_from(still).unwrap());
            line += item.amount.minor_units * i64::try_from(still).unwrap();
            for on in due_soon_dates(item) {
                let said = projection.cautions.iter().any(|caution| matches!(
                    caution,
                    Caution::IncomeDueSoon { item: source, on: date, .. }
                        if *source == item.source && *date == on
                ));
                prop_assert!(said != came.contains(&on), "arrived or said, one of the two");
            }
        }
        let added: i64 = projection.currencies[0]
            .days
            .iter()
            .map(|day| day.inflows.minor_units)
            .sum();
        prop_assert!(added == line, "the line adds what didn't arrive and nothing else");
    }

    /// Pay that always comes nearer its own date than the next is counted exactly once.
    #[test]
    fn steady_pay_counts_exactly_once((item, delays) in steady_pay()) {
        let dates = item.occurrences(date(2026, 1, 1), after(TODAY, 60));
        let came: Vec<(Date, Date)> = dates
            .iter()
            .zip(&delays)
            .map(|(&on, &delay)| (on, after(on, delay)))
            .filter(|&(_, posted)| posted <= TODAY)
            .collect();
        let rows = came
            .iter()
            .map(|&(_, posted)| received(item.category.unwrap(), item.amount, posted))
            .collect();
        let input = earning(TODAY, vec![item], rows);
        let expected: Vec<Date> = came
            .iter()
            .map(|&(on, _)| on)
            .filter(|&on| on >= TODAY)
            .collect();
        prop_assert!(
            arrived(&compute_forecast(&input).unwrap()) == expected,
            "what came early is what is listed"
        );
    }
}

/// The generators make the cases the properties are there for.
#[test]
fn households_cover_the_cases() {
    let mut runner = TestRunner::deterministic();
    let strategy = households();
    let (mut early, mut doubtful, mut both) = (0, 0, 0);
    for _ in 0..512 {
        let input = strategy.new_tree(&mut runner).unwrap().current();
        let forecast = compute_forecast(&input).unwrap();
        let came = !arrived(&forecast).is_empty();
        let said = !forecast.cautions.is_empty();
        early += usize::from(came);
        doubtful += usize::from(said);
        both += usize::from(came && said);
    }
    for (name, count) in [
        ("pay that arrived", early),
        ("pay in doubt", doubtful),
        ("both at once", both),
    ] {
        assert!(count >= 20, "{name}: {count} of 512");
    }
}
