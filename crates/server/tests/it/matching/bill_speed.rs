//! How long a sync and an edit hold the write lock beside a plan, for what matching payments with
//! bills adds (bill matching design §5). It uses nothing that matching brought, so it runs on a
//! commit without it too.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

mod agents;

use std::time::{Duration, Instant};

use coffer_domain::bills::{BillName, BillSaid, BillWay, PaidFrom, PaidFromLabel};
use coffer_domain::ids::{AccountId, CategoryId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    IntervalUnit, PlanDirection, PlanSchedule, PlanSpending, PlanTier, PlannedItemName,
};
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, SplitInput, TransactionOrigin};
use coffer_server::ledger::bill_answers::{BillAnswerInput, BillAnswersInput};
use coffer_server::ledger::bills::BillFilter;
use coffer_server::ledger::plan_items::PlannedItemPatch;
use coffer_server::ledger::transactions::TransactionPatch;
use coffer_store::{
    BillNameRecord, BillNameState, BillWayRecord, NewPlannedItem, NewTransaction, SaidBy,
};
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
                anchor_on: date(2021, 1, 5),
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
    history_of(36, world, account, items, a_month).await
}

/// One edit after five years: 20,000 purchases, and a payment of each of 100 bills every month.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn one_edit_after_five_years_of_100_bills() {
    let world = world().await;
    let checking = account(&world).await;
    let category = super::category(&world, "Bills").await;
    let other = super::category(&world, "Other").await;
    let plan = plan(&world, category, 100, false, date(2021, 11, 10)).await;
    history_of(60, &world, checking.id, 100, 20_000 / 60 + 1).await;
    let links = world.server.store.bill_records().await.unwrap().payments;
    let linked = links.last().unwrap();
    println!("{} links", links.len());
    let (mut filings, mut plans) = (Vec::new(), Vec::new());
    for at in 0..11_i32 {
        let split = SplitInput {
            category: if at % 2 == 0 { other } else { category },
            minor_units: -linked.amount_minor,
            goal: None,
        };
        let filed = TransactionPatch {
            splits: Some(vec![split]),
            ..TransactionPatch::default()
        };
        let started = Instant::now();
        let edit = world
            .ledger
            .update_transaction(&world.alice, linked.transaction, filed);
        edit.await.unwrap();
        filings.push(started.elapsed());

        let costs = PlannedItemPatch {
            amount: Some(usd(6_000 + i64::from(at))),
            ..PlannedItemPatch::default()
        };
        let started = Instant::now();
        let edit = world
            .ledger
            .update_planned_item(&world.alice, plan[0], costs);
        edit.await.unwrap();
        plans.push(started.elapsed());
    }
    println!("a linked payment filed: {:.1?}", median(filings));
    println!("a planned amount: {:.1?}", median(plans));
}

/// Has an agent say of each of `items` that it is on autopay and that `account` pays it, for last
/// month, for this one and, a card that isn't in coffer, for the next: six words, two of which wait.
async fn say_how_paid(world: &World, items: &[PlannedItemId], account: AccountId) {
    let agent = super::bill_links::agent_of(&world.server, &world.alice).await;
    let card = PaidFromLabel::parse("Green card, 4417").unwrap();
    let mut tx = world.server.store.begin().await.unwrap();
    for item in items {
        for (month, is_on, paid_from) in [
            (9, false, PaidFrom::Other(card.clone())),
            (10, true, PaidFrom::Account(account)),
            (11, true, PaidFrom::Other(card.clone())),
        ] {
            for way in [
                BillWay::Autopay(Some(is_on)),
                BillWay::PaidFrom(Some(paid_from)),
            ] {
                let said = BillWayRecord {
                    item: *item,
                    way,
                    from: Some(date(2026, month, 1)),
                    by: SaidBy {
                        member: world.alice.member,
                        agent: agent.agent(),
                    },
                    at: world.server.clock.now(),
                };
                tx.put_bill_way(&said).await.unwrap();
            }
        }
    }
    tx.commit().await.unwrap();
}

/// The first page of 60 and of 100 bills after five years and 20,000 purchases that nobody filed:
/// with each bill paid, with a tenth of them never paid, and with none paid, when each of thousands
/// of dates may have been paid by any purchase since. And free money beside it, which today's rules
/// answer.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn the_bills_after_five_years() {
    let households = [60, 100].map(|bills| [bills, bills * 9 / 10, 0].map(|paid| (bills, paid)));
    for (bills, paid) in households.into_iter().flatten() {
        let world = world().await;
        let checking = account(&world).await;
        let category = super::category(&world, "Bills").await;
        let items = plan(&world, category, bills, false, date(2021, 11, 10)).await;
        history_of(60, &world, checking.id, paid, 20_000 / 60 + 1).await;
        say_how_paid(&world, &items, checking.id).await;
        let all = BillFilter::default();
        let (mut lists, mut forecasts, mut listed) = (Vec::new(), Vec::new(), 0);
        for _ in 0..21 {
            let started = Instant::now();
            let page = world.ledger.list_bills(&world.alice, &all);
            listed = page.await.unwrap().items.len();
            lists.push(started.elapsed());
            let started = Instant::now();
            world.ledger.free_money(&world.alice).await.unwrap();
            forecasts.push(started.elapsed());
        }
        println!(
            "{paid} of {bills} bills paid, {listed} listed: {:.1?}, free money: {:.1?}",
            median(lists),
            median(forecasts)
        );
    }
}

/// Answers for a bill, and taking them back, beside 100 bills over five years and 20,000 purchases:
/// with each bill paid, and with 10 of them never paid. All of it but opening the transaction holds
/// the write lock, so each time is about how long every other write waits. Last, one item's 60 dates
/// answered at once.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn answers_after_five_years_of_100_bills() {
    for paid in [100, 90] {
        let world = world().await;
        let checking = account(&world).await;
        let category = super::category(&world, "Bills").await;
        let plan = plan(&world, category, 100, false, date(2021, 11, 10)).await;
        history_of(60, &world, checking.id, paid, 20_000 / 60 + 1).await;
        let item = *plan.last().unwrap();
        let answer = |days: &[Date], said| BillAnswersInput {
            answers: days
                .iter()
                .map(|due_on| BillAnswerInput {
                    due_on: *due_on,
                    said,
                })
                .collect(),
            ..BillAnswersInput::default()
        };
        let (mut answers, mut undone) = (Vec::new(), Vec::new());
        for _ in 0..5 {
            let owed = answer(&[date(2026, 9, 5)], BillSaid::StillOwed);
            let started = Instant::now();
            let said = world.ledger.answer_bills(&world.alice, item, &owed);
            said.await.unwrap();
            answers.push(started.elapsed());
            let started = Instant::now();
            let back = world
                .ledger
                .undo_bill_answer(&world.alice, item, date(2026, 9, 5));
            back.await.unwrap();
            undone.push(started.elapsed());
        }
        let every: Vec<Date> = (0..58)
            .map(|ago| date(2026, 9, 5).checked_sub(ago.months()).unwrap())
            .collect();
        let every = answer(&every, BillSaid::StillOwed);
        let started = Instant::now();
        let said = world.ledger.answer_bills(&world.alice, item, &every);
        said.await.unwrap();
        println!(
            "{paid} of 100 bills paid: one answer {:.1?}, taken back {:.1?}, 58 dates {:.1?}",
            median(answers),
            median(undone),
            started.elapsed()
        );
    }
}

/// The `months` up to October 2026.
async fn history_of(
    months: i32,
    world: &World,
    account: AccountId,
    items: i32,
    a_month: i32,
) -> TransactionId {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let mut last = None;
    for month in 0..months {
        let ago = (months - 1 - month).months();
        let first = date(2026, 9, 1).checked_sub(ago).unwrap();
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
                buyer: None,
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

/// Syncs that bring one record each after five years of 100 bills: a purchase that pays none, and the
/// payment of a bill.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn a_sync_after_five_years_of_100_bills() {
    let world = world().await;
    let checking = account(&world).await;
    let category = super::category(&world, "Bills").await;
    plan(&world, category, 100, true, date(2021, 11, 10)).await;
    history_of(60, &world, checking.id, 100, 20_000 / 60 + 1).await;
    let link = bound_link(&world, &checking).await;
    let (mut purchases, mut payments) = (Vec::new(), Vec::new());
    for at in 0..41 {
        let bought = record(&format!("shop{at}"), 6, -777, "SHOP NUMBER 3", false);
        let amount = -5_000 - i64::from(at);
        let paid = record(&format!("bill{at}"), 5, amount, &biller(at), false);
        for (listed, times) in [(bought, &mut purchases), (paid, &mut payments)] {
            let started = Instant::now();
            apply(&world, &link, vec![listed], &[], window()).await;
            times.push(started.elapsed());
        }
    }
    println!(
        "a sync of a purchase {:.2?}, of a bill's payment {:.2?}",
        median(purchases),
        median(payments)
    );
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
                buyer: None,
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
