//! A refund flagged as a possible duplicate lowers what the reports say was spent, so they say
//! that it might not have.

use axum::http::{Method, StatusCode};
use serde_json::Value;

use super::{DUPLICATE, budget, world};

/// 200.00 spent and 100.00 refunded, the refund twice: 0.00 spent, or 100.00 if the second one is
/// a copy. Flagging it has to show somewhere in each report.
#[tokio::test]
async fn a_refund_that_may_be_a_copy_is_said() {
    let world = world().await;
    let (checking, food) = world.food_on_checking().await;
    world.posted(checking, "2026-10-06", -20_000, food).await;
    world.posted(checking, "2026-10-08", 10_000, food).await;
    let copy = world.posted(checking, "2026-10-08", 10_000, food).await;
    let spending = "/api/v1/reports/spending?from=2026-10-01&to=2026-10-31";
    let read = async || {
        let (status, text) = world.send(Method::GET, spending, &world.admin, None).await;
        assert_eq!(status, StatusCode::OK, "the spending report answers");
        [world.october().await.to_string(), text]
    };
    let before = read().await;

    world.plant(DUPLICATE, &copy).await;

    let after = read().await;
    let mut silent = vec!["plan versus actual", "spending"];
    let mut same = before
        .iter()
        .zip(&after)
        .map(|(before, after)| before == after);
    silent.retain(|_| same.next() == Some(true));
    assert!(silent.is_empty(), "says nothing of the copy: {silent:?}");
}

/// Buckets and what needs a look give no amount, and count a flagged refund in their caution.
#[tokio::test]
async fn buckets_and_what_needs_a_look_count_a_flagged_refund() {
    let world = world().await;
    let (checking, food) = world.food_on_checking().await;
    world.item(&budget("Groceries", 50_000, food)).await;
    world.posted(checking, "2026-11-06", -20_000, food).await;
    let copy = world.posted(checking, "2026-11-08", 10_000, food).await;
    world.plant(DUPLICATE, &copy).await;
    // Only what a balance shows is read by a forecast.
    world
        .admin_send(
            Method::PUT,
            &format!("/api/v1/accounts/{checking}/balances/2026-11-15"),
            &serde_json::json!({"minor_units": 100_000}),
        )
        .await;

    for path in ["/api/v1/buckets", "/api/v1/needs-a-look"] {
        let (status, text) = world.send(Method::GET, path, &world.admin, None).await;
        assert_eq!(status, StatusCode::OK, "{path} answers");
        let answer: Value = serde_json::from_str(&text).unwrap();
        let said = answer["cautions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|one| one["kind"] == "possible_duplicates" && one["count"] == 1);
        assert!(said, "{path} says nothing of the copy");
    }
}
