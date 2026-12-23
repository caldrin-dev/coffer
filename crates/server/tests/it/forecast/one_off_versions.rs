//! A one-off whose values changed after the day a forecast is asked from (spec §8.9): it is read at
//! the values of the month it falls in, so what a person said of that month is said of what the
//! forecast counts.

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
