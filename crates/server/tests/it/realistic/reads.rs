//! The whole household, synced over 33 months, then read back over the API and over MCP:
//! every answer is compared with what the made-up ledger adds up to.

use std::collections::{BTreeMap, BTreeSet};

use axum::http::Method;
use jiff::ToSpan as _;
use serde_json::{Value, json};

use super::expected::{
    self, LINKED_FROM, REVIEWED_THROUGH, Row, day_of, key_of, links, minor, month, notes_are_kept,
    same,
};
use super::feed::sync_days;
use super::model::{Acct, Cat, Household, LATE_RULE, LATE_RULE_ON, OPENING_DAY, TODAY};
use super::overspends::every_source_offered_is_accepted;
use super::plan::{self, EURO_FUND, FUND_MONTHS};
use super::simulate::household;
use super::world::{World, items};
use crate::mcp::{Answer, tool};

/// How a question is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    Api,
    Mcp,
}

#[tokio::test]
async fn the_whole_household_adds_up_over_the_api_and_mcp() {
    let home = household();
    let world = Box::pin(lived(&home)).await;
    for over in [Over::Api, Over::Mcp] {
        let listed = every_transaction(&world, over).await;
        nothing_is_lost_or_doubled(&world, &listed);
        accounts_hold_their_balances(&world, over, &listed).await;
        reviews_are_counted(&world, over).await;
        spending_is_reported_by_month(&world, over).await;
        net_worth_is_right_each_month(&world, over).await;
        the_forecast_adds_up(&world, over).await;
        free_money_adds_up(&world, over).await;
    }
    what_is_left_to_link(&world).await;
    every_source_offered_is_accepted(&world).await;
}

/// The household's story: syncs as days go by, notes on what is still pending, a rule
/// written late, two evenings of reviews, a plan, and transfers linked at the end.
async fn lived(home: &Household) -> World<'_> {
    let mut world = World::open(home).await;
    for day in sync_days() {
        world.sync(day).await;
        world.note_pending(day).await;
        if day == LATE_RULE_ON {
            let ran = world.run_late_rule().await;
            let there = home.entries.iter().filter(|entry| {
                let shown = entry.posted <= day || entry.pending_amount(day).is_some();
                shown && entry.text.contains(LATE_RULE.0)
            });
            assert_eq!(ran["categorized"], there.count());
            world.review_through(day).await;
        }
        if day == REVIEWED_THROUGH {
            plan::write(&mut world).await;
            world.review_through(day).await;
        }
    }
    assert_eq!(world.last_sync, TODAY);
    link_transfers(&world).await;
    world
}

async fn link_transfers(world: &World<'_>) {
    let mut ids: BTreeMap<_, Vec<String>> = BTreeMap::new();
    for found in world.list("pending=false").await {
        let id = found["id"].as_str().unwrap().to_owned();
        ids.entry(Row::read(world, &found).key())
            .or_default()
            .push(id);
    }
    let mut id_of = |entry| ids.get_mut(&key_of(entry)).and_then(Vec::pop).unwrap();
    for (out, into) in links(world.home) {
        let body = json!({"outflow": id_of(out), "inflow": id_of(into)});
        let made = world.send(Method::POST, "/transfer-links", &body).await;
        let both = out.account.spendable() && into.account.spendable();
        assert_eq!(made["one_movement"], both, "{out:?}");
        if into.account == Acct::Euros {
            assert_eq!(made["rate_check"]["status"], "agrees", "{made}");
        }
    }
}

/// Asks for `path`, or calls the tool that stands for it with the query as arguments.
async fn ask(world: &World<'_>, over: Over, name: &str, path: &str, query: Value) -> Value {
    if over == Over::Api {
        let given = query.as_object().unwrap().iter();
        let written = given.map(|(key, value)| {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            format!("{key}={value}")
        });
        let written = written.collect::<Vec<_>>().join("&");
        return world.get(&format!("{path}?{written}")).await;
    }
    match tool(&world.server, &world.token, name, query).await {
        Answer::Value(value) => value,
        Answer::Problem(problem) => panic!("{name}: {problem}"),
    }
}

/// A transaction of the compact `page` a tool answers unless asked otherwise, put as the API
/// has it in full: an agent reads what isn't there from the page's own `left_out`, and a split
/// is in its transaction's currency.
fn in_full(page: &Value, compact: &Value) -> Value {
    assert_eq!(page["view"], "compact");
    let left_out = page["left_out"].as_str().unwrap();
    let mut whole = compact.clone();
    for (field, nothing) in [
        ("pending", json!(false)),
        ("notes", Value::Null),
        ("flags", json!([])),
        ("duplicate_candidates", json!([])),
    ] {
        assert!(left_out.contains(&format!("`{field}`")), "{field}");
        if compact.get(field).is_none() {
            whole[field] = nothing;
        }
    }
    let currency = &compact["amount"]["currency"];
    for split in whole["splits"].as_array_mut().unwrap() {
        split["amount"] = json!({"minor_units": split["minor_units"], "currency": currency});
    }
    whole
}

/// Every page of the listing, newest first.
async fn every_transaction(world: &World<'_>, over: Over) -> Vec<Value> {
    let mut all: Vec<Value> = Vec::new();
    let mut query = json!({"limit": 200});
    loop {
        let page = ask(
            world,
            over,
            "list_transactions",
            "/transactions",
            query.clone(),
        )
        .await;
        match over {
            Over::Api => all.extend(items(&page).iter().cloned()),
            Over::Mcp => all.extend(items(&page).iter().map(|one| in_full(&page, one))),
        }
        if page["next"].is_null() {
            break;
        }
        assert_eq!(items(&page).len(), 200);
        query["after"] = page["next"].clone();
    }
    let days: Vec<_> = all.iter().map(|one| day_of(&one["posted_on"])).collect();
    assert!(days.is_sorted_by(|a, b| a >= b), "newest first");
    all
}

/// Every purchase is there once, as it posted and filed where it belongs, and what someone
/// wrote on it while it was pending is still on it.
fn nothing_is_lost_or_doubled(world: &World<'_>, listed: &[Value]) {
    let ids: BTreeSet<_> = listed.iter().map(|one| one["id"].as_str()).collect();
    assert_eq!(ids.len(), listed.len(), "no page repeats another");
    let mut found: Vec<Row> = listed.iter().map(|one| Row::read(world, one)).collect();
    found.sort();
    let wanted = expected::rows(world.home, TODAY, REVIEWED_THROUGH);
    same(&found, &wanted, "transactions");

    assert!(world.notes.len() > 100, "{} notes", world.notes.len());
    notes_are_kept(world, listed, TODAY);
    let later = expected::FLAGGED_LATER;
    let wanted: [&[&str]; 3] = [&expected::FLAGGED_IN_2024, &later, &BESIDE_PENDING];
    expected::flags_are(world, listed, &wanted);
}

/// What M6 of spec §8.4 flags today, on purpose: a posted purchase within 4 days of a pending
/// one at the same place for the same amount, or up to 20 % more or less. The provider hasn't
/// said that the pending one is another purchase; once it posts too, the flag goes, as those
/// of the 81 syncs before did.
const BESIDE_PENDING: [&str; 7] = [
    "GreenCard 2026-11-09 -290 METRO TRANSIT FARE: possible_duplicate of 2026-11-12 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending",
    "GreenCard 2026-11-10 -425 SQ *MORNING CUP COFFEE: possible_duplicate of 2026-11-13 -525 SQ *MORNING CUP COFFEE pending",
    "GreenCard 2026-11-11 -290 METRO TRANSIT FARE: possible_duplicate of 2026-11-12 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending",
    "GreenCard 2026-11-12 -290 METRO TRANSIT FARE: possible_duplicate of 2026-11-12 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending",
    "GreenCard 2026-11-12 -290 METRO TRANSIT FARE: possible_duplicate of 2026-11-12 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending",
    "GreenCard 2026-11-13 -290 METRO TRANSIT FARE: possible_duplicate of 2026-11-12 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending",
    "GreenCard 2026-11-14 -290 METRO TRANSIT FARE: possible_duplicate of 2026-11-12 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending | 2026-11-13 -290 METRO TRANSIT FARE pending",
];

/// Each account's balance is its opening balance, plus what the listing adds up to, plus the
/// growth no transaction makes.
async fn accounts_hold_their_balances(world: &World<'_>, over: Over, listed: &[Value]) {
    let answer = ask(world, over, "list_accounts", "/accounts", json!({})).await;
    assert_eq!(items(&answer).len(), Acct::ALL.len());
    for found in items(&answer) {
        let account = world.account(&found["id"]);
        let posted = listed.iter().filter(|one| one["pending"] == false);
        let sum: i64 = posted
            .filter(|one| one["account"] == found["id"])
            .map(|one| minor(&one["amount"]))
            .sum();
        let growth = world.home.growth.iter().filter(|g| g.account == account);
        let grown: i64 = growth.map(|growth| growth.amount).sum();
        let held = minor(&found["latest_balance"]["balance"]);
        assert_eq!(held, account.opening() + sum + grown, "{account:?}");
        assert_eq!(held, world.home.balance(account, TODAY), "{account:?}");
    }
}

async fn reviews_are_counted(world: &World<'_>, over: Over) {
    let rows = expected::rows(world.home, TODAY, REVIEWED_THROUGH);
    let waiting = rows.iter().filter(|row| !row.reviewed).count();
    let path = "/transactions/review-count";
    let answer = ask(world, over, "count_review_queue", path, json!({})).await;
    assert_eq!(answer, json!({"unreviewed": waiting}));
}

/// Plan versus actual over all 36 months.
async fn spending_is_reported_by_month(world: &World<'_>, over: Over) {
    let home = world.home;
    let first = OPENING_DAY.tomorrow().unwrap();
    let query = json!({"from": month(first), "months": 36});
    let path = "/reports/plan-vs-actual";
    let report = ask(world, over, "get_plan_vs_actual", path, query).await;
    let rows = || report["rows"].as_array().unwrap().iter();
    let key = |row: &Value| {
        let cat = world.cat(&row["category"]);
        let currency = if row["currency"] == "EUR" {
            "EUR"
        } else {
            "USD"
        };
        (row["month"].as_str().unwrap().to_owned(), cat, currency)
    };
    let actual = rows()
        .map(|row| (key(row), minor(&row["actual"])))
        .filter(|(_, amount)| *amount != 0);
    let wanted: Vec<_> = expected::actuals(home).into_iter().collect();
    let mut found: Vec<_> = actual.collect();
    found.sort();
    same(&found, &wanted, "actual by month and category");
    let moves = |cat: Cat| cat.kind() == "transfer";
    assert!(!rows().any(|row| moves(key(row).1)), "no transfer is spent");

    let mut planned: BTreeMap<_, i64> = BTreeMap::new();
    for starts in (0..36).map(|after| first + after.months()) {
        let ends = starts.last_of_month().tomorrow().unwrap();
        for item in plan::items() {
            let on = (month(starts), item.cat, "USD");
            *planned.entry(on).or_insert(0) += item.planned(starts, ends);
        }
    }
    planned.retain(|_, amount| *amount != 0);
    let planned: Vec<_> = planned.into_iter().collect();
    let mut found: Vec<_> = rows()
        .map(|row| (key(row), minor(&row["planned"])))
        .filter(|(_, amount)| *amount != 0)
        .collect();
    found.sort();
    same(&found, &planned, "planned by month and category");

    let unfiled = report["uncategorized"].as_array().unwrap().iter();
    let mut unfiled: Vec<_> = unfiled
        .map(|line| {
            let count = line["count"].as_u64().unwrap();
            let currency = line["total"]["currency"].as_str().unwrap().to_owned();
            let on = line["month"].as_str().unwrap().to_owned();
            ((on, currency), (count, minor(&line["total"])))
        })
        .collect();
    unfiled.sort();
    let wanted: Vec<_> = expected::unfiled(home).into_iter().collect();
    same(&unfiled, &wanted, "uncategorized by month");
    what_is_not_spending(&report, home);
}

/// The 529's deposits and the money moved between the household's own accounts are told
/// apart from spending.
fn what_is_not_spending(report: &Value, home: &Household) {
    let mut deposits: BTreeMap<(String, String), i64> = BTreeMap::new();
    for entry in home.posted_by(TODAY).filter(|e| !e.account.ours()) {
        let on = (month(entry.posted), entry.account.currency().to_owned());
        *deposits.entry(on).or_insert(0) += entry.amount;
    }
    let deposits: Vec<_> = deposits.into_iter().collect();
    let found = report["not_the_households"].as_array().unwrap().iter();
    let mut found: Vec<_> = found
        .map(|line| {
            let on = line["month"].as_str().unwrap().to_owned();
            let currency = line["net"]["currency"].as_str().unwrap().to_owned();
            ((on, currency), minor(&line["net"]))
        })
        .collect();
    found.sort();
    same(&found, &deposits, "what isn't the household's");

    let mut moved: BTreeMap<(String, &str), (i64, i64)> = BTreeMap::new();
    let between = links(home).into_iter();
    for (out, into) in between.filter(|(_, into)| into.account.spendable()) {
        let left = (month(out.posted), out.account.currency());
        moved.entry(left).or_default().0 -= out.amount;
        let reached = (month(into.posted), into.account.currency());
        moved.entry(reached).or_default().1 += into.amount;
    }
    let found: BTreeMap<_, _> = report["moved_between_counted_accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            let currency = line["money_out"]["currency"].as_str().unwrap();
            let on = line["month"].as_str().unwrap().to_owned();
            let sizes = (minor(&line["money_out"]), minor(&line["money_in"]));
            ((on, currency), sizes)
        })
        .collect();
    assert_eq!(found, moved);
}

async fn net_worth_is_right_each_month(world: &World<'_>, over: Over) {
    let query = json!({"from": OPENING_DAY, "to": TODAY, "interval": "month"});
    let path = "/reports/net-worth";
    let report = ask(world, over, "get_net_worth", path, query).await;
    assert_eq!(report["blockers"], json!([]));
    let points = report["points"].as_array().unwrap();
    assert_eq!(points.len(), 37, "36 months and the opening day");
    for point in points {
        let on = day_of(&point["on"]);
        assert!(on == on.last_of_month() || on == TODAY);
        let wanted = expected::net_worth(world.home, on);
        assert_eq!(minor(&point["total"]), wanted, "net worth on {on}");
    }
    let buckets = report["buckets"].as_array().unwrap();
    let [college] = buckets.as_slice() else {
        panic!("one bucket: the 529");
    };
    for point in college["points"].as_array().unwrap() {
        let on = day_of(&point["on"]);
        let wanted = world.home.balance(Acct::College, on);
        assert_eq!(minor(&point["total"]), wanted, "the 529 on {on}");
    }
}

fn row<'a>(answer: &'a Value, list: &str, currency: &str) -> &'a Value {
    let rows = answer[list].as_array().unwrap();
    rows.iter().find(|row| row["currency"] == currency).unwrap()
}

async fn the_forecast_adds_up(world: &World<'_>, over: Over) {
    let answer = ask(world, over, "get_forecast", "/forecast", json!({})).await;
    // Two currencies are never netted, so there is no single number.
    assert_eq!(answer["status"], "unavailable");
    assert_eq!(answer["blockers"][0]["kind"], "mixed_currencies");
    let wanted = plan::numbers(world.home);
    let needed = wanted.outflows + wanted.goal_by_end + wanted.fund;
    let dollars = row(&answer, "totals", "USD");
    let found = |name: &str| minor(&dollars[name]);
    assert_eq!(found("cash_available"), wanted.cash);
    assert_eq!(found("planned_outflows"), wanted.outflows, "{answer:#}");
    assert_eq!(found("goals"), wanted.goal_by_end);
    assert_eq!(found("emergency_fund"), wanted.fund, "{FUND_MONTHS} months");
    assert_eq!(found("excluded_inflows"), wanted.income_left_out);
    assert_eq!(found("cash_needed"), needed);
    assert_eq!(found("surplus"), wanted.cash - needed);
    let euros = row(&answer, "totals", "EUR");
    let held = world.home.balance(Acct::Euros, TODAY);
    assert_eq!(minor(&euros["surplus"]), held - EURO_FUND);
}

async fn free_money_adds_up(world: &World<'_>, over: Over) {
    let answer = ask(world, over, "get_free_money", "/free-money", json!({})).await;
    let wanted = plan::numbers(world.home);
    let dollars = row(&answer, "currencies", "USD");
    let need = &dollars["still_need"];
    assert_eq!(
        minor(&need["must_pay_this_month"]),
        wanted.must_pay_this_month
    );
    assert_eq!(minor(&need["must_pay_coming"]), wanted.must_pay_coming);
    assert_eq!(minor(&need["essentials"]), wanted.essentials);
    assert_eq!(minor(&need["flexible"]), wanted.flexible);
    let need =
        wanted.must_pay_this_month + wanted.must_pay_coming + wanted.essentials + wanted.flexible;
    assert_eq!(minor(&dollars["set_aside"]), wanted.goal_by_today);
    let before = wanted.cash - need - wanted.goal_by_today;
    assert_eq!(
        minor(&dollars["emergency_fund_held"]),
        before.clamp(0, wanted.fund)
    );
    let free = (before - wanted.fund).max(0);
    assert_eq!(minor(&dollars["free_money"]), free);
    let euros = row(&answer, "currencies", "EUR");
    let held = world.home.balance(Acct::Euros, TODAY);
    assert_eq!(minor(&euros["free_money"]), held - EURO_FUND);
}

/// Of what is filed as a transfer, the listing for matching holds what nobody linked.
async fn what_is_left_to_link(world: &World<'_>) {
    let linked: BTreeSet<usize> = links(world.home)
        .into_iter()
        .flat_map(|(out, into)| [out.seq, into.seq])
        .collect();
    let left = world.home.posted_by(TODAY).filter(|entry| {
        let moves = entry.parts.iter().any(|(cat, _)| cat.kind() == "transfer");
        moves && !linked.contains(&entry.seq)
    });
    let mut wanted: Vec<_> = left.map(key_of).collect();
    wanted.sort_unstable();
    assert!(wanted.iter().any(|(_, on, ..)| *on < LINKED_FROM));
    let listed = world.list("unmatched_transfer=true").await;
    let mut found: Vec<_> = listed
        .iter()
        .map(|one| Row::read(world, one).key())
        .collect();
    found.sort_unstable();
    same(&found, &wanted, "transfers left to link");
}
