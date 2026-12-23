//! More refunded than spent on a goal, in the currency its target had then: said with its sign where
//! the target is in another currency, and lowering nothing where it is in its own.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::{ITEMS, World, goal_schedule, outflow, usd, world};

fn yen(minor_units: i64) -> Value {
    json!({"minor_units": minor_units, "currency": "JPY"})
}

impl World {
    async fn answer(&self, uri: &str) -> Value {
        let (status, text) = self.send(Method::GET, uri, &self.admin, None).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    }

    /// A trip of 730.00 with 30.00 bought and 50.00 refunded in October, whose target then goes to
    /// `becomes` from November if it says so; returns its uri.
    async fn refunded_trip(&self, becomes: Option<Value>) -> String {
        let travel = self.expense("Travel").await;
        let schedule = goal_schedule("2026-07-15", "2027-07-15");
        let trip = self.item(&outflow("Trip", 73_000, travel, &schedule)).await;
        let uri = format!("{ITEMS}/{}", trip.as_str().unwrap());
        if let Some(amount) = becomes {
            self.admin_send(Method::PATCH, &uri, &json!({"amount": amount}))
                .await;
        }
        let account = self
            .account_with("Checking", "checking", "USD", json!({}))
            .await;
        for (on, spent) in [("2026-10-10", 3_000), ("2026-10-20", -5_000)] {
            self.spend_linked(account, on, spent, travel, &trip).await;
        }
        self.balance(account, "2026-11-09", 1_000_000).await;
        uri
    }
}

#[tokio::test]
async fn a_net_refund_in_another_currency_is_said_with_its_sign() {
    let world = world().await;
    let trip = world.refunded_trip(Some(yen(100_000))).await;

    let item = world.answer(&trip).await;
    let forecast = world.forecast().await;
    let november = world.answer("/api/v1/buckets").await;

    for (case, goal) in [
        ("the plan item", &item["goal"]),
        ("the forecast's line", &forecast["items"][0]["goal"]),
        ("November's bucket", &november["goals"][0]),
    ] {
        assert!(goal["spent"] == yen(0), "{case}: no yen were spent");
        assert!(
            goal["other_currencies"] == json!([usd(-2_000)]),
            "{case}: the refund is said"
        );
    }
}

/// What came back beyond what was spent is no money for the goal: it needs its target, no more.
#[tokio::test]
async fn a_net_refund_in_the_targets_currency_counts_as_nothing_spent() {
    let world = world().await;
    let trip = world.refunded_trip(None).await;

    let item = world.answer(&trip).await;
    let forecast = world.forecast().await;
    let november = world.answer("/api/v1/buckets").await;

    for (case, goal) in [
        ("the plan item", &item["goal"]),
        ("the forecast's line", &forecast["items"][0]["goal"]),
        ("November's bucket", &november["goals"][0]),
    ] {
        assert!(goal["spent"] == usd(0), "{case}: nothing was spent");
        assert!(goal["other_currencies"] == json!([]), "{case}: nor said");
    }
    assert!(
        item["goal"]["remaining"] == usd(73_000),
        "all of it remains"
    );
    assert!(
        item["goal"]["set_aside"] == item["goal"]["accrued"],
        "nothing lowers what is set aside"
    );
}
