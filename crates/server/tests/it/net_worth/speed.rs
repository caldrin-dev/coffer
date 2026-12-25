//! How long the net worth report and why net worth moved take through the router, after five
//! years. The plain report's test uses nothing the other report brought, so it runs on a commit
//! without it too.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use coffer_domain::accounts::BalanceSource;
use coffer_domain::ids::{AccountId, CategoryId, TransactionId};
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, SplitInput, TransactionOrigin};
use coffer_store::{Attribution, BalanceSnapshot, NewTransaction, NewTransferLink, StoreTx};
use jiff::civil::{Date, date};
use jiff::{Timestamp, ToSpan as _};
use serde_json::json;

use super::{REPORT, World, code, world};

const FIRST: Date = date(2021, 11, 1);
/// The day before the month asked.
const RECENT: Date = date(2026, 9, 30);
const LAST: Date = date(2026, 10, 31);
const DAYS: i64 = 1826;
const TRANSACTIONS: i32 = 20_000;
const LINKS: i32 = 1_000;
/// A month, a year and five years.
const RANGES: [(&str, &str); 3] = [
    ("a month", "from=2026-09-30&to=2026-10-31"),
    ("a year", "from=2025-10-31&to=2026-10-31"),
    ("five years", "from=2021-11-01&to=2026-10-31"),
];

/// Ten accounts, one of them in EUR, with a balance each day, and the transactions, each filed
/// and some of them linked.
async fn household() -> World {
    let world = world().await;
    world.display("USD").await;
    let mut categories = Vec::new();
    for (name, kind) in [("Pay", "income"), ("Food", "expense")] {
        let group = json!({"name": name});
        let group = world
            .admin_send(Method::POST, "/api/v1/category-groups", &group)
            .await;
        let body = json!({"group": group["id"], "name": name, "kind": kind});
        let category = world
            .admin_send(Method::POST, "/api/v1/categories", &body)
            .await;
        let id: CategoryId = serde_json::from_value(category["id"].clone()).unwrap();
        categories.push(id);
    }
    let mut accounts = Vec::new();
    for (at, (kind, currency)) in [
        ("checking", "USD"),
        ("checking", "USD"),
        ("checking", "USD"),
        ("savings", "USD"),
        ("savings", "EUR"),
        ("credit_card", "USD"),
        ("brokerage", "USD"),
        ("brokerage", "USD"),
        ("mortgage", "USD"),
        ("property", "USD"),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("Account {at}");
        accounts.push(world.holding_with(&name, kind, currency, json!({})).await);
    }
    let rates: Vec<String> = (0..DAYS / 7)
        .map(|week| FIRST.checked_add((7 * week).days()).unwrap().to_string())
        .collect();
    let rates: Vec<(&str, &str)> = rates.iter().map(|on| (on.as_str(), "1.1")).collect();
    world.rates("USD", &[("2021-10-29", "1.1")]).await;
    world.rates("USD", &rates).await;
    history(&world, &accounts, &categories).await;
    world.rebuild(super::TODAY).await;
    world
}

async fn history(world: &World, accounts: &[AccountId], categories: &[CategoryId]) {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    // Newest first, so that each balance rewrites one day of the daily table.
    for back in 0..DAYS {
        let on = LAST.checked_sub(back.days()).unwrap();
        for (at, account) in accounts.iter().enumerate() {
            let sign = if at == 5 || at == 8 { -1 } else { 1 };
            tx.upsert_balance(BalanceSnapshot {
                account: *account,
                on,
                balance_minor: sign * (1_000_000 + 100 * (DAYS - back)),
                source: BalanceSource::Manual,
                recorded_at: now,
            })
            .await
            .unwrap();
        }
    }
    // From checking to savings, an investment or the loan.
    for at in 0..LINKS {
        let on = day_of(at, LINKS);
        let from = accounts[usize::try_from(at % 3).unwrap()];
        let to = accounts[[3, 6, 7, 8][usize::try_from(at % 4).unwrap()]];
        let outflow = add(&mut tx, from, "USD", on, -50_000, now).await;
        let inflow = add(&mut tx, to, "USD", on, 50_000, now).await;
        let link = NewTransferLink {
            outflow,
            inflow,
            by: alice(world, now),
        };
        tx.insert_transfer_link(link).await.unwrap();
    }
    // The rest, each filed: the investments' as income, the others' as food.
    let rest = TRANSACTIONS - 2 * LINKS;
    for at in 0..rest {
        let holder = [0, 1, 2, 4, 5, 6][usize::try_from(at % 6).unwrap()];
        let (category, amount_minor) = if holder == 6 {
            (categories[0], 1_500)
        } else {
            (categories[1], -2_000)
        };
        let currency = if holder == 4 { "EUR" } else { "USD" };
        let on = day_of(at, rest);
        let id = add(&mut tx, accounts[holder], currency, on, amount_minor, now).await;
        let split = SplitInput {
            category,
            minor_units: amount_minor,
            goal: None,
        };
        let by = alice(world, now);
        tx.replace_splits(id, &[split], by).await.unwrap();
    }
    tx.commit().await.unwrap();
}

fn alice(world: &World, at: Timestamp) -> Attribution {
    Attribution {
        member: Some(world.alice.member),
        agent: None,
        system: None,
        rule: None,
        at,
    }
}

/// The day of the `at`th of `count`, spread evenly over the five years.
fn day_of(at: i32, count: i32) -> Date {
    let after = i64::from(at) * DAYS / i64::from(count);
    FIRST.checked_add(after.days()).unwrap()
}

async fn add(
    tx: &mut StoreTx,
    account: AccountId,
    currency: &str,
    on: Date,
    amount_minor: i64,
    now: Timestamp,
) -> TransactionId {
    let new = NewTransaction {
        origin: TransactionOrigin::Imported,
        account,
        posted_on: on,
        transacted_on: None,
        pending: false,
        amount_minor,
        currency: code(currency),
        raw_description: Description::parse("made up").unwrap(),
        imported_payee: None,
        memo: None,
        buyer: None,
        notes: None,
        created_at: now,
    };
    tx.insert_transaction(new).await.unwrap().id
}

/// The median of 21 answers to `uri`.
async fn median(world: &World, uri: &str) -> Duration {
    let mut times = Vec::new();
    for _ in 0..21 {
        let started = Instant::now();
        let (status, _) = world.send(Method::GET, uri, &world.admin, None).await;
        times.push(started.elapsed());
        assert_eq!(status, StatusCode::OK, "the report answers");
    }
    times.sort();
    times[times.len() / 2]
}

#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn the_net_worth_report_after_five_years() {
    let world = household().await;
    for (range, query) in RANGES {
        let time = median(&world, &format!("{REPORT}?{query}")).await;
        println!("net worth, {range}: {time:.1?}");
    }
}

#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn why_net_worth_moved_after_five_years() {
    let world = household().await;
    for (range, query) in RANGES {
        let time = median(&world, &format!("{REPORT}-change?{query}")).await;
        println!("why it moved, {range}: {time:.1?}");
    }
}

/// 100,000 linked moves over 20 years between 20 accounts, one of which has had no balance
/// since the first day: a month reads its own moves and not that history.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn why_net_worth_moved_in_a_month_after_twenty_years_of_links() {
    const MOVES: i32 = 100_000;
    const YEARS_20: i64 = 7305;
    let world = world().await;
    world.display("USD").await;
    let mut accounts = Vec::new();
    for at in 0..20 {
        let kind = if at % 2 == 0 { "checking" } else { "brokerage" };
        let name = format!("Account {at}");
        accounts.push(world.holding_with(&name, kind, "USD", json!({})).await);
    }
    let first = LAST.checked_sub(YEARS_20.days()).unwrap();
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    for (at, account) in accounts.iter().enumerate() {
        let days = if at == 1 {
            vec![first]
        } else {
            vec![first, RECENT, LAST]
        };
        for on in days {
            tx.upsert_balance(BalanceSnapshot {
                account: *account,
                on,
                balance_minor: 1_000_000,
                source: BalanceSource::Manual,
                recorded_at: now,
            })
            .await
            .unwrap();
        }
    }
    for at in 0..MOVES {
        let after = i64::from(at) * YEARS_20 / i64::from(MOVES);
        let on = first.checked_add(after.days()).unwrap();
        let from = usize::try_from(at % 20).unwrap();
        let outflow = add(&mut tx, accounts[from], "USD", on, -10_000, now).await;
        let to = accounts[(from + 1) % 20];
        let inflow = add(&mut tx, to, "USD", on, 10_000, now).await;
        let link = NewTransferLink {
            outflow,
            inflow,
            by: alice(&world, now),
        };
        tx.insert_transfer_link(link).await.unwrap();
    }
    tx.commit().await.unwrap();
    world.rebuild(super::TODAY).await;

    let query = "from=2026-09-30&to=2026-10-31";
    let time = median(&world, &format!("{REPORT}-change?{query}")).await;

    println!("why it moved, a month after 100,000 links: {time:.1?}");
}
