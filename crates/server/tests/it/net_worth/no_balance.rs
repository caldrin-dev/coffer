//! A counted account that never had a balance: nobody knows what it holds or owes, so the total
//! without it isn't firm.

use serde_json::json;

use super::{TODAY, usd, world};

/// 20,000.00 in checking, and a card with a charge on it whose balance nobody recorded.
#[tokio::test]
async fn a_counted_debt_without_a_balance_keeps_net_worth_from_being_firm() {
    let world = world().await;
    world.display("USD").await;
    let checking = world.holding("Checking", "USD").await;
    world.balance(checking, TODAY, 2_000_000).await;
    let query = format!("from={TODAY}&to={TODAY}&interval=day");
    assert_eq!(world.report(&query).await["status"], "firm", "before it");

    let card = world
        .holding_with("Card", "credit_card", "USD", json!({}))
        .await;
    world
        .admin_send(
            axum::http::Method::POST,
            "/api/v1/transactions",
            &json!({"account": card, "posted_on": TODAY, "minor_units": -800_000,
                    "description": "Purchase"}),
        )
        .await;

    let report = world.report(&query).await;
    assert_eq!(report["points"][0]["total"], usd(2_000_000));
    assert_eq!(report["status"], "provisional", "a debt is missing");
    assert!(
        report["cautions"] == json!([{"kind": "balance_missing", "account": card}]),
        "the card is named"
    );
}

/// A token that can't see the account gets the same bytes with it and without it.
#[tokio::test]
async fn a_hidden_account_without_a_balance_changes_nothing() {
    let world = world().await;
    world.display("USD").await;
    let checking = world.holding("Checking", "USD").await;
    world.balance(checking, TODAY, 2_000_000).await;
    let token = world.sees_only(checking).await;
    let query = format!("from={TODAY}&to={TODAY}&interval=day");
    let before = world.report_as(&token, &query).await;

    world
        .holding_with("Mortgage", "mortgage", "USD", json!({}))
        .await;

    assert!(
        world.report_as(&token, &query).await == before,
        "byte-identical"
    );
}
