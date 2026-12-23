//! A one-off whose values changed after the day a forecast is asked from (spec §8.9): it is read at
//! the values of the later of the month it falls in and the month asked in, by every answer, so
//! what a person said of its month is said of what the forecast counts.

use axum::http::Method;
use serde_json::{Value, json};

use super::{ITEMS, World, noon, one_off_on, outflow, usd, with, world};

impl World {
    /// The three-month forecast from 15 October with planned income counted.
    async fn seen_from_october(&self) -> Value {
        self.forecast_at("?as_of=2026-10-15&horizon_months=3&include_income=true")
            .await
    }
}

/// On 10 October: 2,000.00 in Checking and an emergency fund of 0.
async fn in_october() -> World {
    let world = world().await;
    world.server.clock.set(noon("2026-10-10"));
    let checking = world
        .account_with("Checking", "checking", "USD", json!({}))
        .await;
    world.balance(checking, "2026-10-09", 200_000).await;
    world.emergency_fund(0).await;
    world
}

/// Planned in October as 500.00 coming in on 20 November, corrected in November to 500.00 going
/// out, and paid: neither adds to October's 2,000.00.
#[tokio::test]
async fn a_settled_expense_is_never_counted_as_the_income_it_was_planned_as() {
    let world = in_october().await;
    let refunds = world.category("Refunds", "income").await;
    let home = world.expense("Home").await;
    let planned = outflow("Deposit", 50_000, refunds, &one_off_on("2026-11-20"));
    let deposit = world
        .item(&with(planned, "direction", json!("inflow")))
        .await;
    world.server.clock.set(noon("2026-11-15"));
    let corrected = json!({"direction": "outflow", "category": home});
    let uri = format!("{ITEMS}/{}", deposit.as_str().unwrap());
    world.admin_send(Method::PATCH, &uri, &corrected).await;
    world.settle(&deposit, "2026-11", "paid").await;

    let forecast = world.seen_from_october().await;

    assert!(
        forecast["surplus"] == usd(200_000),
        "the settled expense adds nothing"
    );
}

/// 100.00 planned in October for 20 November is 500.00 since November: the forecast from October
/// needs what November's plan says.
#[tokio::test]
async fn a_one_off_is_needed_at_the_amount_of_its_own_month() {
    let world = in_october().await;
    let home = world.expense("Home").await;
    let roof = world
        .item(&outflow("Roof", 10_000, home, &one_off_on("2026-11-20")))
        .await;
    world.server.clock.set(noon("2026-11-15"));
    let uri = format!("{ITEMS}/{}", roof.as_str().unwrap());
    let raised = json!({"amount": usd(50_000)});
    world.admin_send(Method::PATCH, &uri, &raised).await;

    let forecast = world.seen_from_october().await;

    assert!(forecast["surplus"] == usd(150_000), "500.00 is needed");
}

impl World {
    /// Moves `item`, a one-off of 20 October, to January, changes it there and moves it back.
    async fn changed_while_away(&self, item: &Value, change: &Value) {
        let uri = format!("{ITEMS}/{}", item.as_str().unwrap());
        for patch in [
            json!({"schedule": one_off_on("2027-01-10")}),
            change.clone(),
            json!({"schedule": one_off_on("2026-10-20")}),
        ] {
            self.admin_send(Method::PATCH, &uri, &patch).await;
        }
    }

    /// October's settled amount and planned amount in the forecast, the buckets and the report
    /// must all be `amount`.
    async fn october_is_read_as(&self, amount: i64) {
        let forecast = self.forecast().await;
        let buckets = self.read("/api/v1/buckets?month=2026-10").await;
        let report = self
            .read("/api/v1/reports/plan-vs-actual?from=2026-10&months=1&average_months=1")
            .await;
        for (case, read) in [
            (
                "the forecast's settled line",
                &forecast["settled"][0]["amount"],
            ),
            ("October's bucket", &buckets["buckets"][0]["planned"]),
            ("the report's settled line", &report["settled"][0]["amount"]),
            ("the report's row", &report["rows"][0]["planned"]),
        ] {
            assert!(*read == usd(amount), "{case} reads another month");
        }
    }
}

/// 100.00 going out on 20 October, moved to January, made 5,000.00 there and moved back: every
/// reading of October from November takes November's plan.
#[tokio::test]
async fn a_one_off_moved_back_is_read_alike_everywhere() {
    let world = in_october().await;
    let home = world.expense("Home").await;
    let roof = world
        .item(&outflow("Roof", 10_000, home, &one_off_on("2026-10-20")))
        .await;
    world.server.clock.set(noon("2026-11-15"));
    world
        .changed_while_away(&roof, &json!({"amount": usd(500_000)}))
        .await;
    world.settle(&roof, "2026-10", "paid").await;

    world.october_is_read_as(500_000).await;
}

/// Planned in October as money coming in, made an expense while moved away, and moved back: it can
/// be settled for October.
#[tokio::test]
async fn an_expense_first_planned_as_income_is_settled_for_its_month() {
    let world = in_october().await;
    let refunds = world.category("Refunds", "income").await;
    let home = world.expense("Home").await;
    let planned = outflow("Deposit", 50_000, refunds, &one_off_on("2026-10-20"));
    let deposit = world
        .item(&with(planned, "direction", json!("inflow")))
        .await;
    world.server.clock.set(noon("2026-11-15"));
    let corrected = json!({"direction": "outflow", "category": home});
    world.changed_while_away(&deposit, &corrected).await;

    world.settle(&deposit, "2026-10", "paid").await;

    world.october_is_read_as(50_000).await;
}
