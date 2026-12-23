//! Finished months worked by hand: what they answer while the next month runs and after it, and
//! every example `docs/agent-forecast.md` gives under "Finished months".

use jiff::ToSpan;
use jiff::civil::{Date, date};

use super::super::{figures, food_budget};
use super::{FIRST_DAY, NOW, World, earlier, numbered};
use crate::forecast::tests::{every, household, one_off, paid_on, stored, usd};
use crate::forecast::{Buckets, Caution, ForecastStatus, ItemInput, SpentTransaction};
use crate::ids::CategoryId;
use crate::plan::{IntervalUnit, PlanSchedule, SettlementKind};

const FIRST_OF_DECEMBER: Date = date(2026, 12, 1);

fn planned(items: Vec<ItemInput>, rows: Vec<SpentTransaction>) -> World {
    World {
        accounts: household().accounts,
        items,
        rows,
    }
}

fn bill(home: CategoryId, name: &str, amount: i64, schedule: PlanSchedule) -> ItemInput {
    ItemInput {
        category: Some(home),
        ..stored(name, usd(amount), schedule)
    }
}

fn monthly_from(anchor_on: Date) -> PlanSchedule {
    every(1, IntervalUnit::Months, anchor_on)
}

fn settled_in(mut item: ItemInput, of: i8) -> ItemInput {
    let paid = SettlementKind::Paid;
    assert!(item.settled.insert(numbered(of), paid).is_none());
    item
}

fn not_seen(answer: &Buckets) -> bool {
    answer
        .cautions
        .iter()
        .any(|caution| matches!(caution, Caution::BillNotSeen { .. }))
}

fn november() -> impl Iterator<Item = Date> {
    (1..=30).map(|day| date(2026, 11, day))
}

/// Every two weeks from 5 January, each paid 7 days late, which is as near the next one, and 12
/// October's missed. It is October's own that is missing, however far back the read starts.
#[test]
fn payments_half_way_between_two_bills_shift_no_month() {
    let home = CategoryId::new();
    let schedule = every(2, IntervalUnit::Weeks, date(2026, 1, 5));
    let daycare = bill(home, "Daycare", 100, schedule);
    let missed = date(2026, 10, 12);
    let rows = daycare
        .occurrences(FIRST_DAY, NOW)
        .into_iter()
        .filter(|&on| on != missed)
        .map(|on| paid_on(home, usd(100), on.checked_add(7.days()).unwrap()))
        .collect();
    let world = planned(vec![daycare], rows);
    let october = numbered(10);

    for before in 0..=9 {
        let answer = world.buckets_from(NOW, october, (earlier(october, before), october));
        assert_eq!(
            figures(&answer, "Daycare"),
            [200, 100, 100, 0],
            "read from {before} months before"
        );
        assert!(not_seen(&answer), "read from {before} months before");
        assert_eq!(answer.status, ForecastStatus::Provisional);
    }
}

/// Rent of the 1st: September's paid, October's missed, November's paid on 28 October. October says
/// so on every day of November, and once it is over.
#[test]
fn a_missed_bill_shows_while_the_next_month_runs() {
    let home = CategoryId::new();
    let rent = bill(home, "Rent", 1_000, monthly_from(date(2026, 9, 1)));
    let world = planned(
        vec![rent],
        vec![
            paid_on(home, usd(1_000), date(2026, 9, 1)),
            paid_on(home, usd(1_000), date(2026, 10, 28)),
        ],
    );

    for today in november().chain([FIRST_OF_DECEMBER]) {
        let october = world.buckets(today, numbered(10));
        assert_eq!(
            figures(&october, "Rent"),
            [1_000, 0, 1_000, 0],
            "on {today}"
        );
        assert!(not_seen(&october), "on {today}");
    }
}

/// Rent of the 3rd: October's was paid late, on the 29th, and November's on 5 November. The 29th is
/// nearer 3 November, so until November's own payment posts October's can't be told from missed.
/// From that day it is paid, and stays so in December.
#[test]
fn a_late_payment_is_its_months_once_the_next_bill_is_paid() {
    let home = CategoryId::new();
    let rent = bill(home, "Rent", 1_000, monthly_from(date(2026, 10, 3)));
    let world = planned(
        vec![rent],
        vec![
            paid_on(home, usd(1_000), date(2026, 10, 29)),
            paid_on(home, usd(1_000), date(2026, 11, 5)),
        ],
    );

    for today in november().chain([FIRST_OF_DECEMBER]) {
        let october = world.buckets(today, numbered(10));
        let expected = if today < date(2026, 11, 5) {
            [1_000, 0, 1_000, 0]
        } else {
            [1_000, 1_000, 0, 0]
        };
        assert_eq!(figures(&october, "Rent"), expected, "on {today}");
        assert_eq!(not_seen(&october), expected[1] == 0, "on {today}");
    }
}

/// Rent of 2 November paid on 28 October, and 300 back on 20 November for something else: October's
/// budget has its groceries and never the rent.
#[test]
fn a_refund_while_the_next_month_runs_changes_nothing_in_a_finished_one() {
    let home = CategoryId::new();
    let rent = bill(home, "Rent", 1_000, monthly_from(date(2026, 11, 2)));
    let world = planned(
        vec![rent, food_budget(400, home)],
        vec![
            paid_on(home, usd(250), date(2026, 10, 10)),
            paid_on(home, usd(1_000), date(2026, 10, 28)),
            paid_on(home, usd(-300), date(2026, 11, 20)),
        ],
    );

    for today in november().chain([FIRST_OF_DECEMBER]) {
        let october = world.buckets(today, numbered(10));
        assert_eq!(
            figures(&october, "Groceries"),
            [400, 250, 150, 0],
            "on {today}"
        );
    }
}

/// A bill of 2 November, paid twice: on 28 October and on its day. The forecast gives it the older
/// payment, and the nearer one is what paid it once November is over, so the older one goes back to
/// October's budget. Neither is ever on two budgets or none.
#[test]
fn an_early_payment_goes_back_to_its_month_when_a_nearer_one_paid() {
    let home = CategoryId::new();
    let world = planned(
        vec![
            one_off("Bill", usd(100), date(2026, 11, 2), home),
            food_budget(400, home),
        ],
        vec![
            paid_on(home, usd(100), date(2026, 10, 28)),
            paid_on(home, usd(100), date(2026, 11, 2)),
        ],
    );

    for (today, october, november) in [(date(2026, 11, 20), 0, 100), (FIRST_OF_DECEMBER, 100, 0)] {
        for (of, spent) in [(10, october), (11, november)] {
            let answer = world.buckets(today, numbered(of));
            assert_eq!(
                figures(&answer, "Groceries")[1],
                spent,
                "month {of} on {today}"
            );
        }
    }
}

/// A bill of 100 settled for October, which spent 60, takes the other 40 from November until
/// December.
#[test]
fn this_month_gives_back_what_a_settled_bill_took() {
    let home = CategoryId::new();
    let internet = one_off("Internet", usd(100), date(2026, 10, 15), home);
    let world = planned(
        vec![settled_in(internet, 10), food_budget(400, home)],
        vec![
            paid_on(home, usd(60), date(2026, 10, 9)),
            paid_on(home, usd(150), date(2026, 11, 3)),
        ],
    );

    for (today, november) in [(date(2026, 11, 20), 110), (FIRST_OF_DECEMBER, 150)] {
        let october = world.buckets(today, numbered(10));
        assert_eq!(figures(&october, "Groceries")[1], 0, "October on {today}");
        let answer = world.buckets(today, numbered(11));
        assert_eq!(
            figures(&answer, "Groceries")[1],
            november,
            "November on {today}"
        );
    }
}

/// 100 paid in October for a bill settled there, and 60 of it refunded: October keeps 40, which the
/// bill has. November's forecast takes the 100 again until November is over.
#[test]
fn a_refund_makes_this_month_take_a_settled_bill_again() {
    let home = CategoryId::new();
    let internet = one_off("Internet", usd(100), date(2026, 10, 15), home);
    let world = planned(
        vec![settled_in(internet, 10), food_budget(400, home)],
        vec![
            paid_on(home, usd(100), date(2026, 10, 15)),
            paid_on(home, usd(-60), date(2026, 10, 20)),
            paid_on(home, usd(150), date(2026, 11, 3)),
        ],
    );

    for (today, november) in [(date(2026, 11, 20), 50), (FIRST_OF_DECEMBER, 150)] {
        let october = world.buckets(today, numbered(10));
        assert_eq!(figures(&october, "Groceries")[1], 0, "October on {today}");
        let answer = world.buckets(today, numbered(11));
        assert_eq!(
            figures(&answer, "Groceries")[1],
            november,
            "November on {today}"
        );
    }
}

/// Bills of 100 on 10 and 20 November, paid on the 4th and the 13th. The forecast takes both as
/// paid. The 13th is nearest the 10th, and the 4th is too early for the 20th, so in December one is
/// missed and November's budget has the 100.
#[test]
fn this_month_can_lose_a_bill_when_it_closes() {
    let home = CategoryId::new();
    let schedule = PlanSchedule::Recurring {
        every: 10,
        unit: IntervalUnit::Days,
        anchor_on: date(2026, 11, 10),
        end_on: Some(date(2026, 11, 20)),
    };
    let world = planned(
        vec![
            bill(home, "Cleaner", 100, schedule),
            food_budget(400, home),
        ],
        vec![
            paid_on(home, usd(100), date(2026, 11, 4)),
            paid_on(home, usd(100), date(2026, 11, 13)),
        ],
    );

    for (today, cleaner, groceries) in [
        (date(2026, 11, 30), [200, 200, 0, 0], 0),
        (FIRST_OF_DECEMBER, [200, 100, 100, 0], 100),
    ] {
        let answer = world.buckets(today, numbered(11));
        assert_eq!(figures(&answer, "Cleaner"), cleaner, "on {today}");
        assert_eq!(figures(&answer, "Groceries")[1], groceries, "on {today}");
    }
}

/// 100 every Wednesday from 2 September to 28 October, each paid 4 days late, which is 3 before the
/// next. Nine bills and nine payments, and still the first is missed and the last payment is on
/// November's budget.
#[test]
fn a_bill_paid_nearer_the_next_one_shows_a_missed_one_at_its_start() {
    let home = CategoryId::new();
    let schedule = PlanSchedule::Recurring {
        every: 1,
        unit: IntervalUnit::Weeks,
        anchor_on: date(2026, 9, 2),
        end_on: Some(date(2026, 10, 28)),
    };
    let lessons = bill(home, "Lessons", 100, schedule);
    let rows: Vec<_> = lessons
        .occurrences(FIRST_DAY, NOW)
        .into_iter()
        .map(|on| paid_on(home, usd(100), on.checked_add(4.days()).unwrap()))
        .collect();
    assert_eq!(rows.len(), 9);
    let world = planned(vec![lessons, food_budget(400, home)], rows);

    let september = world.buckets(NOW, numbered(9));
    assert_eq!(figures(&september, "Lessons"), [500, 400, 100, 0]);
    assert!(not_seen(&september));
    let october = world.buckets(NOW, numbered(10));
    assert_eq!(figures(&october, "Lessons"), [400, 400, 0, 0]);
    let november = world.buckets(NOW, numbered(11));
    assert_eq!(figures(&november, "Groceries")[1], 100);
}

/// Bills of 100 on the 5th and 105 on the 8th, paid 100 on the 8th and 105 on the 9th: a nearer date
/// wins over an exact amount, so each has the other's payment. With only the 105 paid, on the 6th, it
/// is the 105 that is missing.
#[test]
fn a_nearer_date_wins_over_an_exact_amount() {
    let home = CategoryId::new();
    let items = vec![
        bill(home, "Phone", 100, monthly_from(date(2026, 10, 5))),
        bill(home, "Water", 105, monthly_from(date(2026, 10, 8))),
    ];
    let both = vec![
        paid_on(home, usd(100), date(2026, 10, 8)),
        paid_on(home, usd(105), date(2026, 10, 9)),
    ];
    let october = planned(items.clone(), both).buckets(NOW, numbered(10));
    assert_eq!(figures(&october, "Phone"), [100, 105, 0, 5]);
    assert_eq!(figures(&october, "Water"), [105, 100, 0, 0]);

    let one = vec![paid_on(home, usd(105), date(2026, 10, 6))];
    let october = planned(items, one).buckets(NOW, numbered(10));
    assert_eq!(figures(&october, "Phone"), [100, 105, 0, 5]);
    assert_eq!(figures(&october, "Water"), [105, 0, 105, 0]);
}

/// Rent of the 15th, missed in October and paid on 15 November: the forecast gives the payment to
/// October's and still needs November's, and October's buckets say October was missed.
#[test]
fn last_months_missed_bill_can_read_as_paid_today() {
    let home = CategoryId::new();
    let rent = bill(home, "Rent", 1_000, monthly_from(date(2026, 9, 15)));
    let world = planned(
        vec![rent],
        vec![
            paid_on(home, usd(1_000), date(2026, 9, 15)),
            paid_on(home, usd(1_000), date(2026, 11, 15)),
        ],
    );
    let missed = [1_000, 0, 1_000, 0];
    let paid = [1_000, 1_000, 0, 0];

    for (today, november) in [(date(2026, 11, 20), missed), (FIRST_OF_DECEMBER, paid)] {
        let october = world.buckets(today, numbered(10));
        assert_eq!(figures(&october, "Rent"), missed, "October on {today}");
        let answer = world.buckets(today, numbered(11));
        assert_eq!(figures(&answer, "Rent"), november, "November on {today}");
    }
}

/// A bill of 200 of 10 September paid on 5 November: too late, so it is on November's budget.
#[test]
fn a_payment_too_late_for_its_bill_is_on_the_budget() {
    let home = CategoryId::new();
    let world = planned(
        vec![
            one_off("Bill", usd(200), date(2026, 9, 10), home),
            food_budget(400, home),
        ],
        vec![paid_on(home, usd(200), date(2026, 11, 5))],
    );

    let september = world.buckets(NOW, numbered(9));
    assert_eq!(figures(&september, "Bill"), [200, 0, 200, 0]);
    let november = world.buckets(NOW, numbered(11));
    assert_eq!(figures(&november, "Groceries")[1], 200);
}

/// Beside a budget of 400, 105 for a bill of 100 may be the budget's, so all of it stays there.
#[test]
fn a_payment_that_might_be_the_budgets_stays_on_it() {
    let home = CategoryId::new();
    let world = planned(
        vec![
            one_off("Bill", usd(100), date(2026, 10, 10), home),
            food_budget(400, home),
        ],
        vec![paid_on(home, usd(105), date(2026, 10, 10))],
    );

    let october = world.buckets(NOW, numbered(10));
    assert_eq!(figures(&october, "Bill"), [100, 0, 100, 0]);
    assert_eq!(figures(&october, "Groceries")[1], 105);
    let unclear = |caution: &Caution| matches!(caution, Caution::BillPaymentUnclear { .. });
    assert!(october.cautions.iter().any(unclear));
}

/// 100 on 28 November fits a bill of 3 December, so it isn't one of 10 October's.
#[test]
fn an_early_payment_pays_no_older_bill() {
    let home = CategoryId::new();
    let world = planned(
        vec![
            one_off("October", usd(100), date(2026, 10, 10), home),
            one_off("December", usd(100), date(2026, 12, 3), home),
            food_budget(400, home),
        ],
        vec![paid_on(home, usd(100), date(2026, 11, 28))],
    );

    for today in [date(2026, 11, 29), NOW] {
        let october = world.buckets(today, numbered(10));
        assert_eq!(
            figures(&october, "October"),
            [100, 0, 100, 0],
            "on {today}"
        );
    }
    let december = world.buckets(NOW, numbered(12));
    assert_eq!(figures(&december, "December"), [100, 100, 0, 0]);
    let november = world.buckets(NOW, numbered(11));
    assert_eq!(figures(&november, "Groceries")[1], 0);
}

/// Rent of 1,000 paid in October and refunded in November stays paid in October, and lowers
/// November's spending.
#[test]
fn a_refund_lowers_the_month_it_was_posted_in() {
    let home = CategoryId::new();
    let world = planned(
        vec![
            one_off("Rent", usd(1_000), date(2026, 10, 5), home),
            food_budget(400, home),
        ],
        vec![
            paid_on(home, usd(1_000), date(2026, 10, 5)),
            paid_on(home, usd(-1_000), date(2026, 11, 3)),
            paid_on(home, usd(200), date(2026, 11, 4)),
        ],
    );

    let october = world.buckets(NOW, numbered(10));
    assert_eq!(figures(&october, "Rent"), [1_000, 1_000, 0, 0]);
    let november = world.buckets(NOW, numbered(11));
    assert_eq!(figures(&november, "Groceries"), [400, 0, 400, 0]);
}
