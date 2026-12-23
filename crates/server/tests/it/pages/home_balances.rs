//! Home's net worth card when an account is left out for want of a balance, and when the total
//! is of an earlier day.

use serde_json::json;

use super::forecast::{section, text_of};
use super::net_worth::alice;
use crate::net_worth::{TODAY, World, world};

async fn card(world: &World) -> String {
    let page = alice(world).await.get("/").await;
    text_of(section(&page.body, "net-worth"))
}

async fn without_balance(world: &World, name: &str) {
    world
        .holding_with(name, "credit_card", "USD", json!({}))
        .await;
}

async fn with_checking() -> World {
    let world = world().await;
    world.display("USD").await;
    let checking = world.holding("Checking", "USD").await;
    world.balance(checking, TODAY, 2_000_000).await;
    world
}

#[tokio::test]
async fn the_account_left_out_is_named() {
    let world = with_checking().await;
    without_balance(&world, "Visa").await;
    assert!(
        card(&world).await.contains(
            "This number could still change. Visa has no balance yet, so it isn't included."
        ),
        "one account by name"
    );
}

#[tokio::test]
async fn several_left_out_are_the_first_and_how_many_more() {
    let world = with_checking().await;
    without_balance(&world, "Visa").await;
    without_balance(&world, "Store card").await;
    assert!(
        card(&world)
            .await
            .contains("Visa and 1 more account have no balance yet, so they aren't included."),
        "the first and the count"
    );
}

#[tokio::test]
async fn a_sole_account_with_no_balance_is_named_not_denied() {
    let world = world().await;
    world.display("USD").await;
    without_balance(&world, "Visa").await;
    let card = card(&world).await;
    assert!(
        card.contains("Visa has no balance yet, so it isn't included."),
        "it is named"
    );
    assert!(
        !card.contains("No accounts count"),
        "the account does count"
    );
}

/// Just after midnight, or with the filling job behind, the total is an earlier day's.
#[tokio::test]
async fn an_earlier_day_of_this_month_is_dated() {
    let world = with_checking().await;
    world.fill("2026-11-09").await;
    world.at("2026-11-10");
    assert!(
        card(&world).await.contains("On 9 November 2026, not today"),
        "dated"
    );
}
