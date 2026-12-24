//! How long a sync and an edit hold the write lock beside a plan, for what matching payments with
//! bills adds (bill matching design §5). It uses nothing that matching brought, so it runs on a
//! commit without it too.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::time::{Duration, Instant};

use coffer_domain::bills::BillName;
use coffer_domain::ids::{AccountId, CategoryId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    IntervalUnit, PlanDirection, PlanSchedule, PlanSpending, PlanTier, PlannedItemName,
};
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, SplitInput, TransactionOrigin};
use coffer_server::ledger::plan_items::PlannedItemPatch;
use coffer_server::ledger::transactions::TransactionPatch;
use coffer_store::{BillNameRecord, BillNameState, NewPlannedItem, NewTransaction, SaidBy};
use jiff::ToSpan as _;
use jiff::civil::{Date, date};

use super::{World, account, apply, bound_link, record, window, world};

fn usd(minor_units: i64) -> Money {
    Money {
        minor_units,
        currency: Currency::parse("USD").unwrap(),
    }
}

fn biller(at: i32) -> String {
    let letter = char::from(b'a' + u8::try_from(at % 26).unwrap());
    format!("biller{letter}{letter}")
}

/// `items` monthly bills written on `written_on`, each of an amount of its own, `named` or not.
async fn plan(
    world: &World,
    category: CategoryId,
    items: i32,
    named: bool,
    written_on: Date,
) -> Vec<PlannedItemId> {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let mut made = Vec::new();
    for at in 0..items {
        let new = NewPlannedItem {
            name: PlannedItemName::parse("Bill").unwrap(),
            category,
            amount: usd(5_000 + i64::from(at)),
            direction: PlanDirection::Outflow,
            account_hint: None,
            notes: None,
            active: true,
            schedule: PlanSchedule::Recurring {
                every: 1,
                unit: IntervalUnit::Months,
                anchor_on: date(2023, 1, 5),
                end_on: None,
            },
            spending: Some(PlanSpending::Bill),
            tier: Some(PlanTier::MustPay),
            written_on,
            created_at: now,
        };
        let item = tx.insert_planned_item(new).await.unwrap().id;
        made.push(item);
        if named {
            let name = BillNameRecord {
                item,
                name: BillName::new(&biller(at), false).unwrap(),
                state: BillNameState::Confirmed,
                by: SaidBy {
                    member: world.alice.member,
                    agent: None,
                },
                at: now,
            };
            tx.put_bill_name(&name).await.unwrap();
        }
    }
    tx.commit().await.unwrap();
    made
}

/// The first sync of `records` purchases beside `items` bills.
async fn synced(records: i32, items: i32, named: bool) -> Duration {
    let world = world().await;
    let checking = account(&world).await;
    let category = super::category(&world, "Bills").await;
    plan(&world, category, items, named, date(2026, 10, 10)).await;
    let link = bound_link(&world, &checking).await;
    let listed = (0..records).map(|at| {
        let amount = -500 - i64::from(at * 37 % 9_000);
        let id = format!("a{at:05}");
        let day = i8::try_from(1 + at % 10).unwrap();
        record(&id, day, amount, &format!("SHOP NUMBER {}", at % 50), false)
    });
    let listed = listed.collect();
    let started = Instant::now();
    apply(&world, &link, listed, &[], window()).await;
    started.elapsed()
}

/// Three years to October 2026: 150 purchases a month, and with 25 bills each one's payment.
async fn three_years(world: &World, account: AccountId, items: i32) -> TransactionId {
    history(world, account, items, 150).await
}

/// The same three years at `a_month` purchases each month.
async fn history(world: &World, account: AccountId, items: i32, a_month: i32) -> TransactionId {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let mut last = None;
    for month in 0..36_i32 {
        let first = date(2023, 10, 1).checked_add(month.months()).unwrap();
        let purchases = (0..a_month).map(|at| {
            let amount = -500 - i64::from(at * 37 % 4_000);
            (at % 28, amount, format!("SHOP NUMBER {}", at % 50))
        });
        let bills = (0..items).map(|at| (5, -5_000 - i64::from(at), biller(at)));
        for (day, amount_minor, text) in bills.chain(purchases) {
            let new = tx.insert_transaction(NewTransaction {
                origin: TransactionOrigin::Imported,
                account,
                posted_on: first.checked_add(day.days()).unwrap(),
                transacted_on: None,
                pending: false,
                amount_minor,
                currency: usd(1).currency,
                raw_description: Description::parse(&text).unwrap(),
                imported_payee: None,
                memo: None,
                notes: None,
                created_at: now,
            });
            last = Some(new.await.unwrap().id);
        }
    }
    tx.commit().await.unwrap();
    last.unwrap()
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn a_first_sync_beside_a_plan() {
    for (records, items, named) in [
        (5_000, 0, false),
        (5_000, 25, false),
        (5_000, 25, true),
        (1, 0, false),
        (1, 25, true),
    ] {
        let mut times = Vec::new();
        for _ in 0..5 {
            times.push(synced(records, items, named).await);
        }
        let time = median(times);
        println!("{records} records, {items} bills, named {named}: {time:.1?}");
    }
}

/// One purchase written by itself after 20,000 others.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn one_record_after_20_000_purchases() {
    for (items, named) in [(0, false), (25, true)] {
        let world = world().await;
        let checking = account(&world).await;
        let category = super::category(&world, "Bills").await;
        plan(&world, category, items, named, date(2026, 10, 10)).await;
        history(&world, checking.id, items, 20_000 / 36 + 1).await;
        let mut times = Vec::new();
        for _ in 0..101 {
            let mut tx = world.server.store.begin().await.unwrap();
            let new = tx.insert_transaction(NewTransaction {
                origin: TransactionOrigin::Imported,
                account: checking.id,
                posted_on: date(2026, 10, 9),
                transacted_on: None,
                pending: false,
                amount_minor: -777,
                currency: usd(1).currency,
                raw_description: Description::parse("SHOP NUMBER 3").unwrap(),
                imported_payee: None,
                memo: None,
                notes: None,
                created_at: world.server.clock.now(),
            });
            new.await.unwrap();
            let started = Instant::now();
            tx.commit().await.unwrap();
            times.push(started.elapsed());
        }
        println!("one record, {items} bills: {:.2?}", median(times));
    }
}

#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn small_writes_after_three_years() {
    for (items, named) in [(0, false), (25, false), (25, true)] {
        let world = world().await;
        let checking = account(&world).await;
        let category = super::category(&world, "Bills").await;
        let plan = plan(&world, category, items, named, date(2023, 10, 10)).await;
        let purchase = three_years(&world, checking.id, items).await;
        let link = bound_link(&world, &checking).await;
        let mut purchases = Vec::new();
        let mut bills = Vec::new();
        let mut filings = Vec::new();
        let mut plans = Vec::new();
        for at in 0..11_i32 {
            let shop = record(&format!("s{at}"), 9, -777, "SHOP NUMBER 3", false);
            let bill = 5_000 + i64::from(at);
            let bill = record(&format!("b{at}"), 9, -bill, &biller(at), false);
            for (what, times) in [(shop, &mut purchases), (bill, &mut bills)] {
                let started = Instant::now();
                apply(&world, &link, vec![what], &[], window()).await;
                times.push(started.elapsed());
            }

            let mut filed = TransactionPatch::default();
            let split = SplitInput {
                category,
                minor_units: -500 - i64::from(149 * 37 % 4_000),
                goal: None,
            };
            filed.splits = Some(if at % 2 == 0 { vec![split] } else { Vec::new() });
            let started = Instant::now();
            let edit = world
                .ledger
                .update_transaction(&world.alice, purchase, filed);
            edit.await.unwrap();
            filings.push(started.elapsed());

            if let Some(item) = plan.first() {
                let patch = PlannedItemPatch {
                    amount: Some(usd(6_000 + i64::from(at))),
                    ..PlannedItemPatch::default()
                };
                let started = Instant::now();
                let edit = world.ledger.update_planned_item(&world.alice, *item, patch);
                edit.await.unwrap();
                plans.push(started.elapsed());
            }
        }
        println!("3 years, {items} bills, named {named}:");
        for (what, times) in [
            ("a synced purchase", purchases),
            ("a synced bill", bills),
            ("a purchase filed", filings),
            ("a planned amount", plans),
        ] {
            if !times.is_empty() {
                println!("  {what}: {:.1?}", median(times));
            }
        }
    }
}
