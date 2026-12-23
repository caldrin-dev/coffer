//! Home once every counted account has closed: the last total is an old one, not today's.

use serde_json::json;

use super::forecast::{section, text_of};
use super::net_worth::alice;
use crate::net_worth::{World, world};

/// 8,000.00 at September's end and 10,000.00 at October's, in an account closed on the 2nd of
/// November; it is the 10th of December.
async fn closed_last_month() -> World {
    let world = world().await;
    world.display("USD").await;
    let savings = world
        .holding_with("Savings", "savings", "USD", json!({}))
        .await;
    world.balance(savings, "2026-09-30", 800_000).await;
    world.balance(savings, "2026-10-31", 1_000_000).await;
    world.patch_holding(savings, &json!({"closed": true})).await;
    world.at("2026-12-10");
    world.fill("2026-12-10").await;
    world
}

async fn card(world: &World) -> String {
    let page = alice(world).await.get("/").await;
    text_of(section(&page.body, "net-worth"))
}

#[tokio::test]
async fn an_old_change_is_not_said_to_be_this_months() {
    let world = closed_last_month().await;
    assert!(
        !card(&world).await.contains("this month"),
        "October's change isn't December's"
    );
}

#[tokio::test]
async fn an_old_total_does_not_stand_undated() {
    let world = closed_last_month().await;
    let card = card(&world).await;
    let dated = ["October", "Oct", "2026-10-31"]
        .iter()
        .any(|day| card.contains(day));
    assert!(
        !card.contains("10,000.00 USD") || dated,
        "October's total needs its day"
    );
}

/// In a new month's first minute the table still ends yesterday, in the month before.
#[tokio::test]
async fn a_month_not_filled_yet_is_not_called_this_one() {
    let world = world().await;
    world.display("USD").await;
    let savings = world.holding("Savings", "USD").await;
    world.balance(savings, "2026-10-31", 1_000_000).await;
    world.at("2026-11-30");
    world.fill("2026-11-30").await;
    world.balance(savings, "2026-11-30", 1_200_000).await;
    let before = card(&world).await;
    assert!(before.contains("Up 2,000.00 USD this month"));
    assert!(!before.contains("not today"));

    world.at("2026-12-01");

    let after = card(&world).await;
    assert!(!after.contains("this month"), "November's change");
    assert!(after.contains("On 30 November 2026, not today"));
}
