//! What paid each bill of a month, the same answer the forecast gives. Worked by hand from the
//! dates and amounts here.

use std::collections::BTreeMap;

use jiff::civil::{Date, date};
use proptest::{prop_assert_eq, proptest};

use super::properties::input;
use super::{
    AS_OF, budget, goal, household, hypothetical, inflow, monthly, one_off, paid_on, stored, usd,
};
use crate::forecast::{
    ForecastInput, ItemInput, LineSource, PaidBy, PaidOccurrence, SpentTransaction,
    bill_payments_posted_in, bills_paid_in, compute_forecast,
};
use crate::ids::CategoryId;
use crate::plan::{CalendarMonth, PlanDirection, PlanSchedule, PlanSpending, SettlementKind};

fn month(of: Date) -> CalendarMonth {
    CalendarMonth::of(of).unwrap()
}

/// The bills of `as_of`'s month for these items and transactions.
fn paid_in(as_of: Date, items: Vec<ItemInput>, rows: Vec<SpentTransaction>) -> Vec<PaidOccurrence> {
    let input = ForecastInput {
        today: as_of,
        as_of,
        items,
        spent_transactions: rows,
        ..household()
    };
    bills_paid_in(&input, month(as_of)).unwrap()
}

fn paid_by(row: &SpentTransaction, amount: i64, difference: i64) -> PaidBy {
    PaidBy {
        transaction: row.transaction,
        posted_on: row.posted_on,
        amount: usd(amount),
        difference: usd(difference),
    }
}

#[test]
fn a_payment_pays_its_occurrence() {
    let home = CategoryId::new();
    let rent = monthly("Rent", usd(1_000), date(2026, 11, 5), home);
    let row = paid_on(home, usd(1_050), date(2026, 11, 5));
    assert_eq!(
        paid_in(AS_OF, vec![rent.clone()], vec![row]),
        [PaidOccurrence {
            source: rent.source,
            on: date(2026, 11, 5),
            planned: usd(1_000),
            paid: Some(paid_by(&row, 1_050, 50)),
            settled: None,
        }]
    );
}

/// The payment fits, but a person said November was skipped, so nothing paid it.
#[test]
fn a_settled_occurrence_is_reported_settled() {
    let home = CategoryId::new();
    let mut rent = monthly("Rent", usd(1_000), date(2026, 11, 5), home);
    rent.settled = BTreeMap::from([(month(AS_OF), SettlementKind::Skipped)]);
    let row = paid_on(home, usd(1_000), date(2026, 11, 5));
    assert_eq!(
        paid_in(AS_OF, vec![rent.clone()], vec![row]),
        [PaidOccurrence {
            source: rent.source,
            on: date(2026, 11, 5),
            planned: usd(1_000),
            paid: None,
            settled: Some(SettlementKind::Skipped),
        }]
    );
}

/// As of 31 October, with transactions read into November: the rent of the 28th was paid on
/// 3 November.
#[test]
fn a_payment_in_the_next_month_pays_last_months_bill() {
    let home = CategoryId::new();
    let rent = monthly("Rent", usd(1_000), date(2026, 10, 28), home);
    let row = paid_on(home, usd(1_000), date(2026, 11, 3));
    let bills = paid_in(date(2026, 10, 31), vec![rent], vec![row]);
    let paid: Vec<(Date, Option<PaidBy>)> = bills.iter().map(|bill| (bill.on, bill.paid)).collect();
    assert_eq!(paid, [(date(2026, 10, 28), Some(paid_by(&row, 1_000, 0)))]);
}

/// The payments posted in November for a rent of the 28th: late for October's on the 3rd, and
/// November's own. The one posted in October isn't November's, whichever bill it paid, and food
/// bought from a budget pays none.
#[test]
fn a_months_payments_are_those_posted_in_it() {
    let home = CategoryId::new();
    let rent = monthly("Rent", usd(1_000), date(2026, 9, 28), home);
    let food = budget(monthly("Food", usd(300), date(2026, 9, 1), home));
    let rows = vec![
        paid_on(home, usd(1_000), date(2026, 10, 2)),
        paid_on(home, usd(1_080), date(2026, 11, 3)),
        paid_on(home, usd(40), date(2026, 11, 4)),
        paid_on(home, usd(1_000), date(2026, 11, 28)),
    ];
    let expected = [paid_by(&rows[1], 1_080, 80), paid_by(&rows[3], 1_000, 0)];
    let as_of = date(2026, 11, 30);
    let seen_since = Some(date(2026, 9, 1));
    let input = ForecastInput::to_match_bills(as_of, vec![rent, food], rows, seen_since);

    let payments = bill_payments_posted_in(&input, month(as_of)).unwrap();

    let paid: Vec<PaidBy> = payments.iter().map(|payment| payment.paid).collect();
    assert_eq!(paid, expected);
    assert!(payments.iter().all(|payment| payment.category == home));
}

/// Every bill and one-off of the month is listed, by date, paid or not, one not yet due and one
/// with no category included. Budgets, goals, income, what-ifs and other months are not.
#[test]
fn only_the_months_stored_bills_are_listed() {
    let home = CategoryId::new();
    let late = one_off("Late", usd(10), date(2026, 11, 30), home);
    let loose = stored(
        "Loose",
        usd(20),
        PlanSchedule::OneOff {
            on: date(2026, 11, 1),
        },
    );
    let uncategorized_budget = ItemInput {
        category: None,
        ..budget(monthly("Food", usd(30), date(2026, 11, 2), home))
    };
    let items = vec![
        late.clone(),
        loose.clone(),
        uncategorized_budget,
        budget(monthly("Fuel", usd(40), date(2026, 11, 2), home)),
        goal("Trip", usd(50), date(2026, 1, 1), date(2026, 11, 20), 0),
        inflow(monthly("Pay", usd(60), date(2026, 11, 3), home)),
        hypothetical(0, one_off("What if", usd(70), date(2026, 11, 4), home)),
        one_off("December", usd(80), date(2026, 12, 1), home),
    ];
    let listed: Vec<(LineSource, Date, Option<PaidBy>)> = paid_in(AS_OF, items, Vec::new())
        .into_iter()
        .map(|bill| (bill.source, bill.on, bill.paid))
        .collect();
    assert_eq!(
        listed,
        [
            (loose.source, date(2026, 11, 1), None),
            (late.source, date(2026, 11, 30), None),
        ]
    );
}

fn is_bill(item: &ItemInput) -> bool {
    matches!(item.source, LineSource::PlannedItem { .. })
        && item.direction == PlanDirection::Outflow
        && item.spending != Some(PlanSpending::Budget)
}

proptest! {
    #[test]
    fn it_agrees_with_the_forecasts_payments(generated in input()) {
        let input = ForecastInput { today: generated.as_of, ..generated };
        let in_month = month(input.as_of);
        let forecast = compute_forecast(&input).unwrap();
        let bills = bills_paid_in(&input, in_month).unwrap();

        let mut expected = 0;
        for item in input.items.iter().filter(|item| is_bill(item)) {
            let line = forecast.items.iter().find(|line| line.source == item.source);
            let payments = line.map_or(&[][..], |line| &line.payments[..]);
            let ours: Vec<&PaidOccurrence> =
                bills.iter().filter(|bill| bill.source == item.source).collect();
            prop_assert_eq!(
                ours.iter().map(|bill| bill.on).collect::<Vec<_>>(),
                item.occurrences_in(in_month)
            );
            expected += ours.len();
            for bill in ours {
                let theirs = payments.iter().find(|payment| payment.on == bill.on);
                prop_assert_eq!(bill.paid, theirs.and_then(|payment| payment.paid_by));
            }
        }
        prop_assert_eq!(bills.len(), expected);
    }
}
