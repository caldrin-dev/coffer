//! What a budget's rollover leaves out of its spending: the payments that paid a bill in its
//! category, as the forecast matches them, wherever `actual` counts them (spec §8.9 R9b).

use axum::http::Method;
use coffer_domain::ids::{AccountId, CategoryId};
use serde_json::{Value, json};

use super::{ITEMS, World, budget, monthly, usd, world};

/// Rent of 1,000.00 from `anchor_on` and a 400.00 budget, both in one category.
async fn home(world: &World, anchor_on: &str) -> CategoryId {
    let home = world.expense("Home").await;
    world
        .item(&monthly("Rent", "outflow", 100_000, home, anchor_on))
        .await;
    world.item(&budget("Upkeep", 40_000, home)).await;
    home
}

/// What the only budget spent, in the report `query` asks for.
async fn spent(world: &World, query: &str) -> Value {
    let report = world.report(query).await;
    let [line] = report["rollovers"].as_array().unwrap().as_slice() else {
        panic!("expected exactly one rollover");
    };
    line["spent"].clone()
}

pub(super) async fn record_balance(world: &World, account: AccountId, on: &str) {
    world
        .admin_send(
            Method::PUT,
            &format!("/api/v1/accounts/{account}/balances/{on}"),
            &json!({"minor_units": 500_000}),
        )
        .await;
}

/// Rent planned 1,000.00 and 1,080.00 paid it: 50.00 is the budget's, not 130.00.
#[tokio::test]
async fn what_paid_the_bill_comes_out_not_what_it_planned() {
    let world = world().await;
    let checking = world.checking().await;
    let home = home(&world, "2026-01-05").await;
    world.posted(checking, "2026-10-05", -108_000, home).await;
    world.posted(checking, "2026-10-12", -5_000, home).await;

    assert_eq!(spent(&world, "from=2026-10&months=1").await, usd(5_000));
}

/// `actual` counts a payment its account's balance doesn't show yet, and one on an account the
/// forecast leaves out, so the matching must see both.
#[tokio::test]
async fn a_bill_paid_on_any_account_actual_counts_is_the_bills() {
    let world = world().await;
    let home = home(&world, "2026-01-05").await;
    let stale = world.holding("Stale", "checking").await;
    record_balance(&world, stale, "2026-08-31").await;
    world.posted(stale, "2026-08-05", -100_000, home).await;
    world.posted(stale, "2026-09-05", -100_000, home).await;
    let left_out = world.holding("Left out", "checking").await;
    world.posted(left_out, "2026-10-05", -100_000, home).await;
    world.posted(left_out, "2026-10-12", -5_000, home).await;
    let uri = format!("/api/v1/accounts/{left_out}");
    world
        .admin_send(Method::PATCH, &uri, &json!({"include_in_forecast": false}))
        .await;

    assert_eq!(
        spent(&world, "from=2026-09&months=1").await,
        usd(0),
        "posted after the account's last balance"
    );
    assert_eq!(
        spent(&world, "from=2026-10&months=1").await,
        usd(5_000),
        "on an account out of the forecast"
    );
}

/// Rent of the 28th: September's was paid on 3 October and October's on 3 November. Each
/// payment comes out of the month it was posted in, once, so a report over the three months
/// is the same as its months added up.
#[tokio::test]
async fn a_bill_paid_late_takes_its_payment_once() {
    let world = world().await;
    let checking = world.checking().await;
    let home = home(&world, "2026-09-28").await;
    world.posted(checking, "2026-08-20", -1_000, home).await;
    world.posted(checking, "2026-10-03", -100_000, home).await;
    world.posted(checking, "2026-10-12", -5_000, home).await;
    world.posted(checking, "2026-11-03", -100_000, home).await;
    world.posted(checking, "2026-11-12", -7_000, home).await;

    for (query, expected) in [
        ("from=2026-09&months=1", 0),
        ("from=2026-10&months=1", 5_000),
        ("from=2026-11&months=1", 7_000),
        ("from=2026-09&months=3", 12_000),
    ] {
        assert_eq!(spent(&world, query).await, usd(expected), "{query}");
    }
}

/// Rent of the 5th from September, and only one payment, on 4 November: it fits October's
/// and November's, and pays one of them. The other 600.00 is too far off to be rent.
#[tokio::test]
async fn one_payment_never_pays_two_months_bills() {
    let world = world().await;
    let checking = world.checking().await;
    let home = home(&world, "2026-09-05").await;
    world.posted(checking, "2026-08-20", -1_000, home).await;
    world.posted(checking, "2026-11-04", -100_000, home).await;
    world.posted(checking, "2026-11-12", -60_000, home).await;

    assert_eq!(spent(&world, "from=2026-09&months=3").await, usd(60_000));
}

/// November's rent, paid on 28 October, comes out of October, where `actual` has it.
#[tokio::test]
async fn a_bill_paid_early_comes_out_of_the_month_it_was_paid_in() {
    let world = world().await;
    let checking = world.checking().await;
    let home = home(&world, "2026-11-01").await;
    world.posted(checking, "2026-10-12", -5_000, home).await;
    world.posted(checking, "2026-10-28", -100_000, home).await;

    for query in ["from=2026-10&months=1", "from=2026-10&months=2"] {
        assert_eq!(spent(&world, query).await, usd(5_000), "{query}");
    }
}

/// October's rent came back whole in November, so nothing paid it. Over both months the two
/// cancel out; taking the payment out alone would leave the budget 1,000.00 too much.
#[tokio::test]
async fn a_payment_refunded_in_a_reported_month_paid_nothing() {
    let world = world().await;
    let checking = world.checking().await;
    let home = home(&world, "2026-01-05").await;
    world.posted(checking, "2026-10-05", -100_000, home).await;
    world.posted(checking, "2026-10-12", -5_000, home).await;
    world.posted(checking, "2026-11-08", 100_000, home).await;

    assert_eq!(spent(&world, "from=2026-10&months=2").await, usd(5_000));
}

/// October's rent was skipped, so of two payments in November one paid November's and the other
/// is the budget's.
#[tokio::test]
async fn a_bill_skipped_in_october_takes_nothing_in_november() {
    let world = world().await;
    let checking = world.checking().await;
    let home = world.expense("Home").await;
    let rent = world
        .item(&monthly("Rent", "outflow", 100_000, home, "2026-10-05"))
        .await;
    world.item(&budget("Upkeep", 40_000, home)).await;
    world.posted(checking, "2026-09-20", -1_000, home).await;
    world.posted(checking, "2026-10-12", -5_000, home).await;
    world.posted(checking, "2026-11-04", -100_000, home).await;
    world.posted(checking, "2026-11-05", -100_000, home).await;
    let query = "from=2026-10&months=2";
    assert_eq!(spent(&world, query).await, usd(5_000), "both paid a rent");

    world.settle(&rent, "2026-10", "skipped").await;

    assert_eq!(spent(&world, query).await, usd(105_000));
}

/// October's rent was settled as paid, and nothing fits it: October has 600.00 that may be it and
/// November 700.00. It takes 1,000.00 over the two months, not from each.
#[tokio::test]
async fn a_settled_bill_is_taken_once_over_the_months() {
    let world = world().await;
    let checking = world.checking().await;
    let home = world.expense("Home").await;
    let mut rent = monthly("Rent", "outflow", 100_000, home, "2026-10-05");
    rent["schedule"]["end_on"] = json!("2026-10-31");
    let rent = world.item(&rent).await;
    world.item(&budget("Upkeep", 40_000, home)).await;
    world.posted(checking, "2026-09-20", -1_000, home).await;
    world.posted(checking, "2026-10-12", -60_000, home).await;
    world.posted(checking, "2026-11-03", -70_000, home).await;

    world.settle(&rent, "2026-10", "paid").await;

    assert_eq!(spent(&world, "from=2026-10&months=2").await, usd(30_000));
}

/// A bill and a budget in dollars and in euros, in one category. The 1,000.00 euros are as much
/// as the dollar rent and too far off the euro one, so they are the euro budget's.
#[tokio::test]
async fn bills_in_two_currencies_are_paid_apart() {
    let world = world().await;
    let home = world.expense("Home").await;
    for (currency, bill, posted) in [
        ("USD", 100_000, &[100_000_i64, 5_000][..]),
        ("EUR", 80_000, &[80_000, 7_000, 100_000]),
    ] {
        let account = world.holding_in(currency, "checking", currency).await;
        for mut item in [
            monthly("Rent", "outflow", bill, home, "2026-01-05"),
            budget("Upkeep", 40_000, home),
        ] {
            item["amount"]["currency"] = json!(currency);
            world.item(&item).await;
        }
        for minor_units in posted {
            world
                .posted(account, "2026-10-05", -minor_units, home)
                .await;
        }
    }

    let report = world.report("from=2026-10&months=1").await;

    let spent: Vec<&Value> = report["rollovers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| &line["spent"])
        .collect();
    let euros = json!({"minor_units": 107_000, "currency": "EUR"});
    assert_eq!(spent, [&euros, &usd(5_000)]);
}

/// The rent is 1,500.00 from November: October's payment is matched to what October planned.
#[tokio::test]
async fn a_past_months_payment_is_matched_to_that_months_amount() {
    let world = world().await;
    let checking = world.checking().await;
    let home = world.expense("Home").await;
    let rent = world
        .item(&monthly("Rent", "outflow", 100_000, home, "2026-01-05"))
        .await;
    world.item(&budget("Upkeep", 40_000, home)).await;
    world.posted(checking, "2026-10-05", -100_000, home).await;
    world.posted(checking, "2026-10-12", -5_000, home).await;
    world
        .admin_send(
            Method::PATCH,
            &format!("{ITEMS}/{}", rent.as_str().unwrap()),
            &json!({"amount": usd(150_000), "effective_from": "2026-11"}),
        )
        .await;

    assert_eq!(spent(&world, "from=2026-10&months=1").await, usd(5_000));
}
