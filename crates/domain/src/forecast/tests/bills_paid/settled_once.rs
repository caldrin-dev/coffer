//! A bill settled as paid comes off a category's budgets once, whichever months see it. Each case
//! is worked by hand: what bills take of October's and of November's spending.

use jiff::civil::{Date, date};

use super::super::{budget, monthly, one_off, paid_on, usd};
use super::{month, taken_in};
use crate::forecast::ItemInput;
use crate::ids::CategoryId;
use crate::plan::{IntervalUnit, PlanSchedule, SettlementKind};

const DAYS: [Date; 2] = [date(2026, 10, 31), date(2026, 11, 30)];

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

/// What bills take of October and November together, and of each month reported alone, which is
/// what the forecast on its last day takes.
fn taken(home: CategoryId, items: &[ItemInput], posted: &[(i64, Date)]) -> [Vec<i64>; 2] {
    let rows: Vec<_> = posted
        .iter()
        .map(|&(minor, on)| paid_on(home, usd(minor), on))
        .collect();
    let alone = DAYS.map(|day| taken_in(&[day], items, &rows)[0]);
    [taken_in(&DAYS, items, &rows), alone.to_vec()]
}

/// October gives the only payment that fits, of 3 November, to September's unpaid bill, and
/// charges its own bill to what October spent. November no longer looks at September's, so
/// October's bill takes the payment: the 100 October lost is given back.
#[test]
fn a_payment_found_after_the_charge_takes_nothing_more() {
    let home = CategoryId::new();
    let items = [
        bill(100, date(2026, 9, 5), home),
        settled(bill(100, oct(5), home), oct(5)),
        upkeep(home),
    ];
    let posted = [(80, oct(12)), (70, oct(13)), (100, nov(3))];
    assert_eq!(taken(home, &items, &posted), [vec![100, 0], vec![100, 100]]);
}

/// The same for a rent of every month: November's own takes a payment too.
#[test]
fn a_monthly_bill_found_paid_after_the_charge_counts_once() {
    let home = CategoryId::new();
    let rent = monthly("Rent", usd(100), date(2026, 9, 5), home);
    let items = [settled(rent, oct(5)), upkeep(home)];
    let posted = [(80, oct(12)), (70, oct(13)), (100, nov(3)), (100, nov(4))];
    assert_eq!(
        taken(home, &items, &posted),
        [vec![100, 100], vec![100, 200]]
    );
}

/// October had 60 to charge, and the payment was 105: 45 more.
#[test]
fn a_payment_above_what_was_charged_takes_the_rest() {
    let home = CategoryId::new();
    let items = [
        bill(100, date(2026, 9, 5), home),
        settled(bill(100, oct(5), home), oct(5)),
        upkeep(home),
    ];
    let posted = [(60, oct(12)), (105, nov(3))];
    assert_eq!(taken(home, &items, &posted), [vec![60, 45], vec![60, 105]]);
}

/// The budget ended in October, so what it lost to the charge can't be given back in November:
/// October gets it back.
#[test]
fn a_payment_found_after_the_budget_ended_gives_the_charge_back() {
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
    assert_eq!(taken(home, &items, &posted)[0], [0, 100]);
}

/// October sees a payment of 3 November that fits, and charges nothing. In November it pays the
/// bill of the 9th, so October's claims the 80 left, as the forecast in November says.
#[test]
fn a_payment_that_goes_to_another_bill_leaves_the_claim_open() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, oct(5), home), oct(5)),
        bill(100, nov(9), home),
        upkeep(home),
    ];
    let posted = [(100, nov(3)), (80, nov(12))];
    assert_eq!(taken(home, &items, &posted)[0], [0, 180]);
}

/// The budget starts in November, so October's 100 are no budget's and can't be how the bill of
/// 3 November was paid: November's 60 and 40 are.
#[test]
fn a_month_with_no_budget_running_uses_up_no_claim() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, nov(3), home), nov(3)),
        budget(monthly("Upkeep", usd(500), nov(1), home)),
    ];
    let posted = [(70, oct(12)), (30, oct(13)), (60, nov(4)), (40, nov(5))];
    assert_eq!(taken(home, &items, &posted), [vec![0, 100], vec![0, 100]]);
}

/// Two bills settled, one payment of 105. With neither settled it would pay the one of 105 and the
/// other would need 100, so settling both keeps no more than 100 of the rest off October's budget,
/// and the last 5 of the claim of 105 are November's to take.
#[test]
fn a_claim_the_floor_held_back_stays_open() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, nov(3), home), nov(3)),
        settled(bill(105, nov(3), home), nov(3)),
        upkeep(home),
    ];
    let posted = [(105, oct(28)), (51, oct(12)), (51, oct(13)), (50, nov(12))];
    assert_eq!(taken(home, &items, &posted), [vec![205, 5], vec![205, 50]]);
}

/// The bills are November's, and October's last week claimed 40 of the 105. November's floor is
/// about its own claims, so what October took isn't added on top of it: 105 paid and 65 claimed.
#[test]
fn a_floor_is_no_higher_for_what_an_earlier_month_took() {
    let home = CategoryId::new();
    let items = [
        settled(bill(100, nov(3), home), nov(3)),
        settled(bill(105, nov(3), home), nov(3)),
        upkeep(home),
    ];
    let posted = [(40, oct(12)), (105, nov(5)), (70, nov(12)), (130, nov(13))];
    assert_eq!(taken(home, &items, &posted), [vec![40, 170], vec![40, 205]]);
}
