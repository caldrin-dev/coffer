//! A goal whose currency changed before anything was linked to it: a month from before the change
//! still says what was spent in the currency it was spent in.

use axum::http::Method;
use coffer_domain::ids::{AccountId, CategoryId};
use coffer_domain::transactions::SplitInput;
use serde_json::{Value, json};

use super::{ITEMS, World, goal, usd, world};
use crate::forced_links::force_splits;

fn yen(minor_units: i64) -> Value {
    json!({"minor_units": minor_units, "currency": "JPY"})
}

/// A trip planned in dollars until October and in yen from November: the world, the trip, its
/// category, and an account in yen.
async fn in_yen_from_november() -> (World, Value, CategoryId, AccountId) {
    let world = world().await;
    let account = world.holding_in("Yen", "checking", "JPY").await;
    let travel = world.expense("Travel").await;
    let trip = world.item(&goal("Trip", 1_200, travel)).await;
    let uri = format!("{ITEMS}/{}", trip.as_str().unwrap());
    world
        .admin_send(Method::PATCH, &uri, &json!({"amount": yen(300_000)}))
        .await;
    (world, trip, travel, account)
}

impl World {
    /// `minor_units` spent on 20 October from `account`, linked to `goal` as an earlier release
    /// took it, whatever currency October planned.
    async fn force_linked(
        &self,
        account: AccountId,
        minor_units: i64,
        category: CategoryId,
        goal: &Value,
    ) {
        let id = self.manual(account, "2026-10-20", -minor_units).await;
        let split = SplitInput {
            category,
            minor_units: -minor_units,
            goal: Some(goal.as_str().unwrap().parse().unwrap()),
        };
        force_splits(&self.server, self.alice.member, &id, &[split]).await;
    }
}

/// October's ¥10,000 are reported in yen, never as 100.00 dollars.
#[tokio::test]
async fn a_yen_purchase_is_never_reported_in_dollars() {
    let (world, trip, travel, account) = in_yen_from_november().await;
    world.force_linked(account, 10_000, travel, &trip).await;

    let report = world.october().await;

    let line = World::goal_line(&report);
    assert!(line["spent_against"] == usd(0), "no dollars were spent");
    assert!(
        line["other_currencies"] == json!([yen(10_000)]),
        "the yen are said"
    );
}

/// 36.00 dollars and ¥10,000 of the same month are two amounts, never one sum.
#[tokio::test]
async fn two_currencies_of_one_month_are_never_added() {
    let (world, trip, travel, account) = in_yen_from_november().await;
    let checking = world.checking().await;
    world
        .posted_linked(checking, "2026-10-12", -3_600, travel, &trip)
        .await;
    world.force_linked(account, 10_000, travel, &trip).await;

    let report = world.october().await;

    let line = World::goal_line(&report);
    assert!(line["spent_against"] == usd(3_600), "the dollars");
    assert!(line["other_currencies"] == json!([yen(10_000)]), "the yen");
}

/// More yen refunded than spent in the month is said with its sign.
#[tokio::test]
async fn a_net_refund_in_another_currency_is_said_with_its_sign() {
    let (world, trip, travel, account) = in_yen_from_november().await;
    for spent in [3_000, -5_000] {
        world.force_linked(account, spent, travel, &trip).await;
    }

    let report = world.october().await;

    let line = World::goal_line(&report);
    assert_eq!(line["other_currencies"], json!([yen(-2_000)]));
}
