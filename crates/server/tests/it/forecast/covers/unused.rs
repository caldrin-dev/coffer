//! Covers that are no longer needed: what says so during their month, and what does once it is over.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::super::{caution, kinds, noon, outflow, usd, with, world};
use super::later_changes::UNUSED;
use super::{confirmed, cover, figures, from, named};

/// Upkeep of 300.00 a quarter from October: 200.00 spent then and 150.00 in November, so 50.00
/// over, which the hobbies cover. Then November's purchase is filed elsewhere. Free money holds
/// nothing for the upkeep in November, so the hobbies' 50.00 are free, and every answer says so.
#[tokio::test]
async fn a_cover_of_a_longer_budget_that_is_no_longer_over_is_said_to_be_unused() {
    let world = world().await;
    let plan = world.overspent().await;
    let home = world.expense("Home").await;
    let quarterly =
        json!({"type": "recurring", "every": 3, "unit": "months", "anchor_on": "2026-10-01"});
    let upkeep = outflow("Upkeep", 30_000, home, &quarterly);
    let upkeep = world.item(&with(upkeep, "spending", json!("budget"))).await;
    world.spend(plan.checking, "2026-10-08", 20_000, home).await;
    let paid = world
        .spend_linked(plan.checking, "2026-11-08", 15_000, home, &Value::Null)
        .await;
    let before = world.free().await;
    let made = world
        .cover(&cover(&from(&plan.hobbies), &upkeep, 5_000))
        .await;
    assert_eq!(world.free().await, before + 5_000);
    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(figures(&buckets, "Upkeep"), [35_000, 35_000, 0, 0]);
    let said = kinds(&buckets, "cautions");
    assert!(!said.contains(&UNUSED.to_owned()), "October counts too");

    world.file_elsewhere(&paid, 15_000).await;

    assert_eq!(world.free().await, before + 5_000);
    world.says_unused(&made, 5_000).await;
    let later = world.read("/api/v1/forecast?as_of=2026-11-20").await;
    assert_eq!(caution(&later, UNUSED)["unused"], usd(5_000));
    let path = "/api/v1/forecast/what-if";
    let (status, text) = world
        .send(Method::POST, path, &world.admin, Some(&json!({})))
        .await;
    assert_eq!(status, StatusCode::OK);
    let imagined: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(caution(&imagined, UNUSED)["unused"], usd(5_000));

    assert_eq!(world.take_back(&made).await, StatusCode::NO_CONTENT);
    assert_eq!(world.free().await, before);
    let free = world.read("/api/v1/free-money").await;
    assert!(!kinds(&free, "cautions").contains(&UNUSED.to_owned()));
}

/// The trip covers 100.00 of a rent whose payment is then filed elsewhere, and nobody takes the
/// cover back. From 1 December the money it moved stays moved: what the trip has yet to catch up
/// counts as free, and the trip says so.
#[tokio::test]
async fn an_unused_cover_not_taken_back_in_its_month_leaves_its_goal_short() {
    let world = world().await;
    let plan = world.overspent().await;
    let home = world.category_of("Rent").await;
    world.server.clock.set(noon("2026-11-21"));
    let paid = world
        .spend_linked(plan.checking, "2026-11-20", 210_000, home, &Value::Null)
        .await;
    world.balance(plan.checking, "2026-11-20", 790_000).await;
    let made = world
        .cover(&confirmed(cover(&from(&plan.trip), &plan.rent, 10_000)))
        .await;
    world.file_elsewhere(&paid, 210_000).await;

    world.server.clock.set(noon("2026-11-30"));
    world.balance(plan.checking, "2026-11-30", 790_000).await;
    assert_eq!(world.free().await, 302_018);
    world.says_unused(&made, 10_000).await;

    world.server.clock.set(noon("2026-12-01"));
    world.balance(plan.checking, "2026-12-01", 790_000).await;
    let free = world.read("/api/v1/free-money").await;
    // 2,572.00 had it been taken back.
    assert_eq!(free["currencies"][0]["free_money"], usd(257_200 + 9_576));
    assert!(!kinds(&free, "cautions").contains(&UNUSED.to_owned()));
    let buckets = world.read("/api/v1/buckets").await;
    let trip = named(&buckets, "goals", "Trip");
    assert_eq!(trip["drawn"], usd(10_000));
    assert_eq!(trip["short"], usd(9_576));
    assert_eq!(world.take_back(&made).await, StatusCode::CONFLICT);
}
