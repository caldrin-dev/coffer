//! A goal whose currency changed before anything was linked to it: a month from before the change
//! still says what was spent in the currency it was spent in.

use axum::http::Method;
use serde_json::json;

use super::{ITEMS, TRANSACTIONS, goal, usd, world};

/// Planned in dollars, in yen from November, then October's ¥10,000 purchase is linked: refused,
/// or reported in yen, never as 100.00 dollars.
#[tokio::test]
async fn a_yen_purchase_is_never_reported_in_dollars() {
    let world = world().await;
    let yen = world.holding_in("Yen", "checking", "JPY").await;
    let travel = world.expense("Travel").await;
    let trip = world.item(&goal("Trip", 1_200, travel)).await;
    let id = trip.as_str().unwrap();
    world
        .admin_send(
            Method::PATCH,
            &format!("{ITEMS}/{id}"),
            &json!({"amount": {"minor_units": 300_000, "currency": "JPY"}}),
        )
        .await;
    let purchase = world.manual(yen, "2026-10-20", -10_000).await;
    let linked = json!({"splits": [{"category": travel, "minor_units": -10_000, "goal": trip}]});
    world
        .send(
            Method::PATCH,
            &format!("{TRANSACTIONS}/{purchase}"),
            &world.admin,
            Some(&linked),
        )
        .await;

    let report = world.october().await;

    let goals = report["goals"].as_array().unwrap();
    assert!(
        goals.iter().all(|row| row["spent_against"] != usd(10_000)),
        "nothing was spent in dollars"
    );
}
