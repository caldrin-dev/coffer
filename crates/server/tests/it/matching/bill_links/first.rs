//! The first matching of the items there were at the upgrade (bill matching design §12): each bill
//! at the plan it was paid under, one item at a time, and what each budget carried into the month.

use std::sync::Arc;
use std::time::{Duration, Instant};

use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    IntervalUnit, PlanDirection, PlanSchedule, PlanSpending, PlanTier, PlannedItemName,
};
use coffer_store::{NewPlannedItem, StoreError};
use jiff::ToSpan as _;
use jiff::tz::TimeZone;

use super::moved::{USD_10, costs, due, fortnightly};
use super::*;

/// Puts every item there is on the list, as the upgrade did.
pub(super) async fn upgraded(world: &World) {
    let all =
        "INSERT INTO bills_first_matching (item_id) SELECT id FROM planned_items WHERE ? = ''";
    let store = &world.server.store;
    store.execute_unchecked_for_tests(all, "").await.unwrap();
}

pub(super) async fn run_job(world: &World) -> Result<(), StoreError> {
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    let clock = Arc::clone(&world.server.clock);
    coffer_server::bills::match_first(&world.server.store, clock, TimeZone::UTC, &stopped).await
}

pub(super) async fn waiting(world: &World) -> usize {
    let store = &world.server.store;
    store.items_awaiting_first_matching().await.unwrap().len()
}

/// 10.00 were paid on the 6th of November, and the plan changed on the 15th. The bill stays paid,
/// at what it was paid at, on the day it has now. Another run changes nothing.
#[tokio::test]
async fn a_change_of_plan_since_leaves_a_bill_as_it_was_paid() {
    let moved = json!({"schedule": monthly("2026-11-25")});
    let paused = json!({"active": false});
    for (case, patch, on, kept) in [
        ("amount", costs(1_200), "2026-11-05", true),
        ("day", moved, "2026-11-25", false),
        ("pause", paused, "2026-11-05", false),
    ] {
        let rent = rent().await;
        upgraded(&rent.world).await;
        rent.pay("2026-11-06", USD_10).await;
        rent.change(&patch).await;
        assert_eq!(rent.links().await, [], "{case}");

        run_job(&rent.world).await.unwrap();

        assert_eq!(rent.links().await, one(on, USD_10, "exact"), "{case}");
        let amounts = if kept {
            vec![(on.to_owned(), USD_10)]
        } else {
            Vec::new()
        };
        assert_eq!(rent.kept().await, amounts, "{case}");
        assert_eq!(waiting(&rent.world).await, 0, "{case}");
        let before = rent.stored().await;
        upgraded(&rent.world).await;
        run_job(&rent.world).await.unwrap();
        assert_eq!(rent.stored().await, before, "{case}");
    }
}

/// 9.00 of 10.00 are paid under the name, and the plan is cut to 9.00: nothing is left open.
#[tokio::test]
async fn a_bill_paid_in_part_is_judged_at_the_plan_that_came_after() {
    let rent = rent().await;
    upgraded(&rent.world).await;
    rent.confirm_name().await;
    rent.pay("2026-11-06", 900).await;
    rent.change(&costs(900)).await;
    run_job(&rent.world).await.unwrap();
    assert_eq!(rent.links().await, one("2026-11-05", 900, "name"));
    assert_eq!(rent.kept().await, []);
}

impl Rent {
    pub(super) async fn refuse(&self, transaction: TransactionId, item: PlannedItemId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        let refusal = BillRefusalRecord {
            transaction,
            item,
            by: self.by(),
            at: self.world.server.clock.now(),
        };
        tx.put_bill_refusal(&refusal).await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn what_people_said_stands() {
    let rent = rent().await;
    upgraded(&rent.world).await;
    let refused = rent.pay("2026-11-06", USD_10).await;
    let linked = rent.pay("2026-11-07", 400).await;
    rent.link_by_hand(linked, date(2026, 11, 5), 400).await;
    rent.refuse(refused, id(&rent.item)).await;
    rent.change(&costs(1_200)).await;
    let before = rent.stored().await;
    run_job(&rent.world).await.unwrap();
    assert_eq!(rent.stored().await, before);
    assert_eq!(waiting(&rent.world).await, 0);
}

/// The same payment, before a raise, is linked unless a member refused it.
#[tokio::test]
async fn a_payment_a_member_refused_is_not_linked() {
    let linked = one("2026-11-05", USD_10, "exact");
    for (case, is_refused, links) in [("refused", true, Vec::new()), ("not", false, linked)] {
        let rent = rent().await;
        upgraded(&rent.world).await;
        let payment = rent.pay("2026-11-06", USD_10).await;
        if is_refused {
            rent.refuse(payment, id(&rent.item)).await;
        }
        rent.change(&costs(1_200)).await;

        run_job(&rent.world).await.unwrap();

        assert_eq!(rent.links().await, links, "{case}");
        assert_eq!(waiting(&rent.world).await, 0, "{case}");
    }
}

/// The plan of the water changes on 15 November, before the payment that somebody linked to
/// November's rent posts, or before the second bill it pays has a date. What was paid on the 6th
/// is something else: that link pays the rent, or leaves only its rest, whatever day is judged.
#[tokio::test]
async fn a_bill_somebody_linked_takes_no_other_payment_of_before() {
    let rent_only = |minor| vec![("rent", date(2026, 11, 5), minor)];
    let both = vec![
        ("rent", date(2026, 11, 5), USD_10),
        ("water", date(2026, 11, 29), 1_500),
    ];
    let mut wrong = Vec::new();
    for (case, on, minor, pays, other, is_named) in [
        (
            "whole",
            "2026-11-20",
            USD_10,
            rent_only(USD_10),
            USD_10,
            false,
        ),
        ("in part", "2026-11-20", 600, rent_only(600), 900, true),
        ("two bills", "2026-11-08", 2_500, both, USD_10, false),
    ] {
        let rent = rent().await;
        let world = &rent.world;
        let water = outflow("Water", 1_500, rent.category, &monthly("2026-11-01"));
        let water = world.item(&water).await;
        upgraded(world).await;
        if is_named {
            rent.confirm_name().await;
        }
        rent.pay("2026-11-06", other).await;
        let uri = format!("/api/v1/plan-items/{}", water.as_str().unwrap());
        let schedule = json!({"schedule": fortnightly()});
        world.admin_send(Method::PATCH, &uri, &schedule).await;
        world
            .server
            .clock
            .advance(jiff::SignedDuration::from_hours(24 * 7));
        let linked = rent.pay(on, minor).await;
        let mut tx = world.server.store.begin().await.unwrap();
        for (of, on, amount_minor) in pays {
            let item = if of == "rent" { &rent.item } else { &water };
            let link = BillPaymentRecord {
                transaction: linked,
                bill: BillId { item: id(item), on },
                amount_minor,
                made_by: LinkMadeBy::Person(rent.by()),
                closes: false,
                created_at: world.server.clock.now(),
            };
            tx.put_bill_payment(&link).await.unwrap();
        }
        tx.commit().await.unwrap();
        let before = rent.stored().await;

        run_job(world).await.unwrap();

        if rent.stored().await != before {
            wrong.push(case);
        }
        assert_eq!(waiting(world).await, 0, "{case}");
    }
    assert_eq!(wrong, [""; 0]);
}

/// The plan is cut from 12.00 to 10.00, and somebody links 10.00 that posted before: they pay all
/// of the bill, so 2.00 of before the cut aren't its rest.
#[tokio::test]
async fn a_bill_paid_whole_today_has_no_rest_under_the_plan_of_before() {
    let rent = due(1_200, &monthly("2026-11-05")).await;
    upgraded(&rent.world).await;
    rent.confirm_name().await;
    rent.pay("2026-11-06", 200).await;
    let linked = rent.pay("2026-11-07", USD_10).await;
    rent.change(&costs(USD_10)).await;
    rent.link_by_hand(linked, date(2026, 11, 5), USD_10).await;
    let before = rent.stored().await;

    run_job(&rent.world).await.unwrap();

    assert_eq!(rent.stored().await, before);
    assert_eq!(waiting(&rent.world).await, 0);
}

/// The rent goes from 10.00 USD to 9.00 EUR, and in some cases back. Somebody links a payment to
/// November's after `linked_after` of these changes. What was paid on the 6th is what the rent cost
/// under another of its plans, and pays nothing: the link holds the bill, in whichever currency.
///
/// Only the plan of today may take it, as it would on any write: with 4.00 EUR linked and the rent
/// back at 10.00 USD, the bill is open and those 10.00 pay it.
#[tokio::test]
async fn a_bill_somebody_linked_takes_no_payment_in_another_currency() {
    let (dollars, euros) = ((USD_10, "USD"), (900, "EUR"));
    let there: &[_] = &[euros];
    let and_back: &[_] = &[euros, dollars];
    let mut wrong = Vec::new();
    for (case, plans, other, linked, linked_after) in [
        ("whole", there, dollars, euros, 1),
        ("in part", there, dollars, (400, "EUR"), 1),
        ("back, whole", and_back, euros, dollars, 2),
        ("back, in part", and_back, euros, (400, "USD"), 2),
        ("whole, then back", and_back, dollars, euros, 1),
        ("in part, then back", and_back, dollars, (400, "EUR"), 1),
    ] {
        let rent = rent().await;
        let world = &rent.world;
        let in_euros = world.account_with("Euros", "checking", "EUR", json!({}));
        let in_euros = in_euros.await;
        let pay = async |on, (minor, currency)| -> TransactionId {
            let account = if currency == "EUR" {
                in_euros
            } else {
                rent.checking
            };
            let paid = world.spend_linked(account, on, minor, rent.category, &Value::Null);
            let paid = id(&paid.await);
            rent.hand_to_bank(paid).await;
            paid
        };
        upgraded(world).await;
        pay("2026-11-06", other).await;
        for (at, (minor, currency)) in plans.iter().enumerate() {
            let costs = json!({"amount": {"minor_units": minor, "currency": currency}});
            rent.change(&costs).await;
            let a_day = jiff::SignedDuration::from_hours(24);
            world.server.clock.advance(a_day);
            if at + 1 == linked_after {
                let paid = pay("2026-11-10", linked).await;
                let on = date(2026, 11, 5);
                rent.link_by_hand(paid, on, linked.0).await;
            }
        }
        let before = rent.stored().await;
        assert_eq!(before.payments.len(), 1, "{case}");

        run_job(world).await.unwrap();

        if case == "in part, then back" {
            let mut links = rent.links().await;
            links.sort_unstable();
            let on = "2026-11-05".to_owned();
            let both = [(on.clone(), 400, "member"), (on, USD_10, "exact")];
            assert_eq!(links, both, "{case}");
            assert_eq!(rent.kept().await, [], "{case}");
        } else if rent.stored().await != before {
            wrong.push(case);
        }
        assert_eq!(waiting(world).await, 0, "{case}");
    }
    assert_eq!(wrong, [""; 0]);
}

/// A raise judged between two payments: 6.00 of 10.00 had posted by then, so what was linked for
/// later doesn't make 10.00 the amount it was paid at.
#[tokio::test]
async fn a_payment_of_after_a_raise_keeps_no_amount_of_before() {
    let rent = rent().await;
    let world = &rent.world;
    upgraded(world).await;
    rent.confirm_name().await;
    rent.pay("2026-11-06", 600).await;
    rent.change(&costs(1_200)).await;
    world
        .server
        .clock
        .advance(jiff::SignedDuration::from_hours(24 * 7));
    let linked = rent.pay("2026-11-20", 400).await;
    rent.link_by_hand(linked, date(2026, 11, 5), 400).await;

    run_job(world).await.unwrap();

    let mut links = rent.links().await;
    links.sort_unstable();
    let on = "2026-11-05".to_owned();
    assert_eq!(links, [(on.clone(), 400, "member"), (on, 600, "name")]);
    assert_eq!(rent.kept().await, []);
}

/// Rent, water of 15.00 and a garden of 40.00, each paid once.
struct Three {
    rent: Rent,
    water: Value,
    garden: Value,
    garden_paid: TransactionId,
}

async fn three() -> Three {
    let rent = rent().await;
    let day = monthly("2026-11-07");
    let water = outflow("Water", 1_500, rent.category, &day);
    let water = rent.world.item(&water).await;
    let garden = outflow("Garden", 4_000, rent.category, &day);
    let garden = rent.world.item(&garden).await;
    upgraded(&rent.world).await;
    rent.pay("2026-11-06", USD_10).await;
    rent.pay("2026-11-08", 1_500).await;
    let garden_paid = rent.pay("2026-11-09", 4_000).await;
    Three {
        rent,
        water,
        garden,
        garden_paid,
    }
}

impl Three {
    /// What each link pays, the least first.
    async fn paid(&self) -> Vec<i64> {
        let links = self.rent.links().await.into_iter();
        let mut paid: Vec<i64> = links.map(|(_, minor, _)| minor).collect();
        paid.sort_unstable();
        paid
    }
}

/// The water's link can't be written, which stops no other. Somebody refuses the garden's payment
/// before the next run, and that one goes on with what is left.
#[tokio::test]
async fn what_is_left_is_matched_by_the_next_run_and_a_write_between_stands() {
    let three = three().await;
    let world = &three.rent.world;
    let store = &world.server.store;
    let broken = "CREATE TRIGGER no_water BEFORE INSERT ON bill_payments \
                  WHEN NEW.minor_units = 1500 BEGIN SELECT RAISE(ABORT, 'no'); END";
    store.execute_unchecked_for_tests(broken, "").await.unwrap();
    // What stops the job altogether leaves it to the next run too.
    let _ = run_job(world).await;
    let _ = run_job(world).await;
    assert!(!three.paid().await.contains(&1_500));
    assert!(waiting(world).await > 0);

    let garden = id(&three.garden);
    three.rent.refuse(three.garden_paid, garden).await;
    let mended = "DROP TRIGGER no_water";
    store.execute_unchecked_for_tests(mended, "").await.unwrap();
    run_job(world).await.unwrap();

    assert_eq!(three.paid().await, [1_000, 1_500]);
    assert_eq!(waiting(world).await, 0);
}

#[tokio::test]
async fn an_item_that_cannot_be_read_holds_up_no_other() {
    let three = three().await;
    let world = &three.rent.world;
    let store = &world.server.store;
    let water = three.water.as_str().unwrap();
    let broken = "UPDATE planned_items SET name = '' WHERE id = ?";
    let update = store.execute_unchecked_for_tests(broken, water);
    update.await.unwrap();
    run_job(world).await.unwrap();
    assert_eq!(three.paid().await, [1_000, 4_000]);
    assert_eq!(waiting(world).await, 1);
    let mut tx = store.begin_read().await.unwrap();
    assert_eq!(tx.bills_touched().await.unwrap().failing.len(), 1);
    drop(tx);

    let mended = "UPDATE planned_items SET name = 'Water' WHERE id = ?";
    let update = store.execute_unchecked_for_tests(mended, water);
    update.await.unwrap();
    run_job(world).await.unwrap();
    assert_eq!(three.paid().await, [1_000, 1_500, 4_000]);
    assert_eq!(waiting(world).await, 0);
}

/// 300.00 of clothes a quarter from October. What October left is what November's buckets show
/// before its own 50.00, whether the job runs in November or in December, and stays as written.
#[tokio::test]
async fn a_budget_keeps_what_it_carried_into_the_month_of_the_upgrade() {
    for (october, left) in [(10_000, 20_000), (35_000, -5_000), (-4_000, 34_000)] {
        for days_later in [0, 30] {
            let rent = due(USD_10, &monthly("2026-11-05")).await;
            let world = &rent.world;
            let clothes = world.expense("Clothes").await;
            let every_quarter = json!({"type": "recurring", "every": 3, "unit": "months",
                                       "anchor_on": "2026-10-10"});
            let mut body = outflow("Clothes", 30_000, clothes, &every_quarter);
            body["spending"] = json!("budget");
            let budget: PlannedItemId = id(&world.item(&body).await);
            let spend = |on, minor| world.spend(rent.checking, on, minor, clothes);
            spend("2026-10-20", october).await;
            spend("2026-11-10", 5_000).await;
            let ledger = world.server.app_state().ledger;
            let shown = ledger.buckets(&world.alice, None).await.unwrap();
            let shown = shown.buckets.iter().find(|one| one.item == budget).unwrap();
            let shown = shown.left.minor_units - shown.over.minor_units;
            upgraded(world).await;
            let later = jiff::SignedDuration::from_hours(24 * days_later);
            world.server.clock.advance(later);

            run_job(world).await.unwrap();

            let store = &world.server.store;
            let openings = store.budget_openings().await.unwrap();
            let [opening] = openings.as_slice() else {
                panic!("expected one opening");
            };
            assert_eq!(opening.item, budget);
            assert_eq!(opening.month.to_string(), "2026-11");
            assert_eq!(opening.left.minor_units, left);
            assert_eq!(left - 5_000, shown);
            assert_eq!(waiting(world).await, 0);

            spend("2026-10-21", 700).await;
            upgraded(world).await;
            run_job(world).await.unwrap();
            assert_eq!(store.budget_openings().await.unwrap(), openings);
        }
    }
}

fn usd(minor_units: i64) -> Money {
    Money {
        minor_units,
        currency: Currency::parse("USD").unwrap(),
    }
}

fn biller(at: i64) -> String {
    let letter = |at: i64| char::from(b'a' + u8::try_from(at).unwrap());
    format!("biller{}{}", letter(at / 26), letter(at % 26))
}

/// 100 monthly bills, half of them with a name, each changed on one of 15 days of November.
async fn a_hundred_bills(rent: &Rent) {
    let store = &rent.world.server.store;
    let mut tx = store.begin().await.unwrap();
    for at in 0..100_i64 {
        let new = NewPlannedItem {
            name: PlannedItemName::parse("Bill").unwrap(),
            category: rent.category,
            amount: usd(5_000 + at),
            direction: PlanDirection::Outflow,
            account_hint: None,
            notes: None,
            active: true,
            schedule: PlanSchedule::Recurring {
                every: 1,
                unit: IntervalUnit::Months,
                anchor_on: date(2021, 1, 5),
                end_on: None,
            },
            spending: Some(PlanSpending::Bill),
            tier: Some(PlanTier::MustPay),
            written_on: date(2026, 10, 1),
            created_at: rent.world.server.clock.now(),
        };
        let item = tx.insert_planned_item(new).await.unwrap().id;
        if at % 2 == 0 {
            let name = BillName::new(&biller(at), false).unwrap();
            let named = BillNameRecord {
                item,
                name,
                ..rent.name()
            };
            tx.put_bill_name(&named).await.unwrap();
        }
    }
    tx.commit().await.unwrap();
    let change = "INSERT INTO planned_item_versions (item_id, seq, effective_from, written_on, \
        amount_minor, currency, direction, category_id, spending, tier, is_approximate) \
        SELECT item_id, 2, '2026-11', printf('2026-11-%02d', 1 + amount_minor % 15), \
        amount_minor + 700, currency, direction, category_id, spending, tier, 0 \
        FROM planned_item_versions WHERE ? = ''";
    store.execute_unchecked_for_tests(change, "").await.unwrap();
}

/// 334 a month for five years, a payment of each bill among them.
pub(super) async fn twenty_thousand_payments(rent: &Rent) {
    let mut tx = rent.world.server.store.begin().await.unwrap();
    for month in 0..60_i32 {
        let first = date(2021, 12, 1).checked_add(month.months()).unwrap();
        for at in 0..334_i64 {
            let (day, minor, text) = if at < 100 {
                (4, 5_000 + at, biller(at))
            } else {
                let shop = format!("SHOP NUMBER {}", at % 50);
                (at % 14, 500 + at * 37 % 4_000, shop)
            };
            let new = NewTransaction {
                origin: TransactionOrigin::Imported,
                account: rent.checking,
                posted_on: first.checked_add(day.days()).unwrap(),
                transacted_on: None,
                pending: false,
                amount_minor: -minor,
                currency: usd(1).currency,
                raw_description: Description::parse(&text).unwrap(),
                imported_payee: None,
                memo: None,
                buyer: None,
                notes: None,
                created_at: rent.world.server.clock.now(),
            };
            tx.insert_transaction(new).await.unwrap();
        }
    }
    tx.commit().await.unwrap();
}

/// How long the job takes, and how long the longest write beside it waited for its turn.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn how_long_a_write_waits_beside_the_first_matching() {
    let rent = rent().await;
    let world = &rent.world;
    a_hundred_bills(&rent).await;
    upgraded(world).await;
    twenty_thousand_payments(&rent).await;

    let started = Instant::now();
    let beside = async {
        let mut longest = Duration::ZERO;
        while waiting(world).await > 0 {
            let asked = Instant::now();
            drop(world.server.store.begin().await.unwrap());
            longest = longest.max(asked.elapsed());
        }
        longest
    };
    let (done, longest) = tokio::join!(run_job(world), beside);
    done.unwrap();
    println!(
        "all: {:.1?}, the longest wait: {longest:.1?}",
        started.elapsed()
    );
    println!("{} links", rent.links().await.len());
}
