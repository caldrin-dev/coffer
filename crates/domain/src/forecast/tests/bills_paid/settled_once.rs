//! A bill settled as paid comes off a category's budgets once, whichever months are read. Each case
//! is worked by hand: what bills take of October's and of November's spending, both over.

use jiff::civil::{Date, date};

use super::super::{budget, monthly, one_off, paid_on, usd};
use super::{month, taken_in};
use crate::forecast::ItemInput;
use crate::ids::CategoryId;
use crate::plan::{IntervalUnit, PlanSchedule, SettlementKind};

const DAYS: [Date; 2] = [date(2026, 10, 31), date(2026, 11, 30)];
const DECEMBER: Date = date(2026, 12, 15);

const fn oct(day: i8) -> Date {
    date(2026, 10, day)
}

const fn nov(day: i8) -> Date {
    date(2026, 11, day)
}

/// `item`, with the month of `on` settled as paid.
fn settled(mut item: ItemInput, on: Date) -> ItemInput {
    item.settled.insert(month(on), SettlementKind::Paid);
    item
}

fn bill(minor: i64, on: Date, home: CategoryId) -> ItemInput {
    one_off("Bill", usd(minor), on, home)
}

/// A budget of 500 a month since September.
fn upkeep(home: CategoryId) -> ItemInput {
    budget(monthly("Upkeep", usd(500), date(2026, 9, 20), home))
}

/// What bills take of October and of November, the same read together and each month alone.
fn taken(home: CategoryId, items: &[ItemInput], posted: &[(i64, Date)]) -> Vec<i64> {
    let rows: Vec<_> = posted
        .iter()
        .map(|&(minor, on)| paid_on(home, usd(minor), on))
        .collect();
    let together = taken_in(DECEMBER, &DAYS, items, &rows);
    let alone = DAYS.map(|day| taken_in(DECEMBER, &[day], items, &rows)[0]);
    assert_eq!(together, alone, "together, and a month at a time");
    together
}

/// The only payment that fits, of 3 November, is too late for September's bill, so it is
/// October's, which then claims nothing of October's 150.
#[test]
fn a_payment_found_after_the_charge_takes_nothing_more() {
    let home = CategoryId::new();
    let items = [
        bill(100, date(2026, 9, 5), home),
        settled(bill(100, oct(5), home), oct(5)),
        upkeep(home),
    ];
    let posted = [(80, oct(12)), (70, oct(13)), (100, nov(3))];
    assert_eq!(taken(home, &items, &posted), [0, 100]);
}

/// The same for a rent of every month: the payment of 4 November is nearer November's rent, and
/// that of 3 November is left for October's.
#[test]
fn a_monthly_bill_found_paid_after_the_charge_counts_once() {
    let home = CategoryId::new();
    let rent = monthly("Rent", usd(100), date(2026, 9, 5), home);
    let items = [settled(rent, oct(5)), upkeep(home)];
    let posted = [(80, oct(12)), (70, oct(13)), (100, nov(3)), (100, nov(4))];
    assert_eq!(taken(home, &items, &posted), [0, 200]);
}

/// The payment is all the bill's, the 5 above its amount included.
#[test]
fn a_late_payment_above_the_bill_comes_off_whole() {
    let home = CategoryId::new();
    let items = [
        bill(100, date(2026, 9, 5), home),
        settled(bill(100, oct(5), home), oct(5)),
        upkeep(home),
    ];
    let posted = [(60, oct(12)), (105, nov(3))];
    assert_eq!(taken(home, &items, &posted), [0, 105]);
}

/// The budget ended in October. It loses nothing to a payment of November.
#[test]
fn a_payment_found_after_the_budget_ended_takes_nothing_from_it() {
    let home = CategoryId::new();
    let ended = ItemInput {
        schedule: PlanSchedule::Recurring {
            every: 1,
            unit: IntervalUnit::Months,
            anchor_on: date(2026, 9, 20),
            end_on: Some(oct(31)),
        },
        ..upkeep(home)
    };
    let items = [
        bill(100, date(2026, 9, 5), home),
        settled(bill(100, oct(5), home), oct(5)),
        ended,
    ];
    let posted = [(80, oct(12)), (70, oct(13)), (100, nov(3))];
    assert_eq!(taken(home, &items, &posted), [0, 100]);
}

/// The payment of 3 November is nearer the bill of the 9th. October's bill has nothing to claim in
/// October, and November's 80 stay on its budget.
#[test]
fn a_payment_that_goes_to_another_bill_leaves_no_claim_on_its_month() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, oct(5), home), oct(5)),
        bill(100, nov(9), home),
        upkeep(home),
    ];
    let posted = [(100, nov(3)), (80, nov(12))];
    assert_eq!(taken(home, &items, &posted), [0, 100]);
}

/// October's 100 can't be how the bill of 3 November was paid: November's 60 and 40 are.
#[test]
fn a_claim_is_on_the_bills_own_month() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, nov(3), home), nov(3)),
        budget(monthly("Upkeep", usd(500), nov(1), home)),
    ];
    let posted = [(70, oct(12)), (30, oct(13)), (60, nov(4)), (40, nov(5))];
    assert_eq!(taken(home, &items, &posted), [0, 100]);
}

/// Two bills settled, one payment of 105, on 28 October: it pays the one of 105, the nearest in
/// amount. The other claims November's 50, all there is, and none of October's 102.
#[test]
fn an_early_payment_and_a_claim_come_off_their_own_months() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, nov(3), home), nov(3)),
        settled(bill(105, nov(3), home), nov(3)),
        upkeep(home),
    ];
    let posted = [(105, oct(28)), (51, oct(12)), (51, oct(13)), (50, nov(12))];
    assert_eq!(taken(home, &items, &posted), [105, 50]);
}

/// Of November's 305, 105 paid one bill, and the other claims 100 of the 200 left. October's 40 are
/// its budget's.
#[test]
fn a_payment_and_a_claim_share_a_month() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, nov(3), home), nov(3)),
        settled(bill(105, nov(3), home), nov(3)),
        upkeep(home),
    ];
    let posted = [(40, oct(12)), (105, nov(5)), (70, nov(12)), (130, nov(13))];
    assert_eq!(taken(home, &items, &posted), [0, 205]);
}
