//! Settling a month whose version of the item isn't today's (spec §8.9 R9a; money redesign §10.7):
//! whether a month can be settled, and whether its settlement still stands, are questions about the
//! values in force in that month.

use axum::http::{Method, StatusCode};
use coffer_domain::ids::{AccountId, CategoryId};
use coffer_domain::plan::SettlementKind;
use coffer_store::{AuditFilter, PageRequest, SettlementRecord};
use serde_json::{Value, json};

use super::settled::holding;
use super::{ITEMS, World, monthly, noon, one_off_on, outflow, usd, with};

impl World {
    /// Patches `item`, which must succeed; returns the item.
    async fn edited(&self, item: &Value, patch: &Value) -> Value {
        let uri = format!("{ITEMS}/{}", item.as_str().unwrap());
        self.admin_send(Method::PATCH, &uri, patch).await
    }

    /// Marks `item`'s `month` paid, and says whether that was taken.
    async fn marked_paid(&self, item: &Value, month: &str) -> StatusCode {
        let uri = format!("{ITEMS}/{}/settlements/{month}", item.as_str().unwrap());
        let body = json!({"kind": "paid"});
        self.send(Method::PUT, &uri, &self.admin, Some(&body))
            .await
            .0
    }

    async fn still_need(&self) -> Value {
        let (status, text) = self
            .send(Method::GET, "/api/v1/free-money", &self.admin, None)
            .await;
        assert_eq!(status, StatusCode::OK);
        let answer: Value = serde_json::from_str(&text).unwrap();
        answer["currencies"][0]["still_need"]["total"].clone()
    }
}

/// 500.00 a month on the 20th, a bill in November and a budget from December.
async fn a_budget_from_december() -> (World, AccountId, CategoryId, Value) {
    let (world, checking) = holding().await;
    let home = world.expense("Home").await;
    let item = world
        .item(&outflow("Upkeep", 50_000, home, &monthly("2026-11-20")))
        .await;
    let becomes = json!({"spending": "budget", "tier": "flexible", "effective_from": "next_month"});
    world.edited(&item, &becomes).await;
    (world, checking, home, item)
}

#[tokio::test]
async fn a_month_an_item_is_a_budget_in_cannot_be_settled() {
    let (world, _, _, item) = a_budget_from_december().await;

    let answer = world.marked_paid(&item, "2026-12").await;

    assert_eq!(answer, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_month_an_item_is_a_bill_in_can_be_settled_while_it_is_still_a_budget() {
    let (world, _) = holding().await;
    let home = world.expense("Home").await;
    let budget = outflow("Upkeep", 50_000, home, &monthly("2026-11-20"));
    let item = world.item(&with(budget, "spending", json!("budget"))).await;
    let becomes = json!({"spending": "bill", "effective_from": "next_month"});
    world.edited(&item, &becomes).await;

    let answer = world.marked_paid(&item, "2026-12").await;

    assert_eq!(answer, StatusCode::OK);
}

/// On 10 December 100.00 of the month's 500.00 is spent, so 400.00 is still needed, whatever was
/// said of December while the item was a bill.
#[tokio::test]
async fn a_budget_whose_month_was_marked_paid_ahead_still_needs_what_is_unspent() {
    let (world, checking, home, item) = a_budget_from_december().await;
    world.marked_paid(&item, "2026-12").await;
    world.server.clock.set(noon("2026-12-10"));
    world.balance(checking, "2026-12-09", 1_000_000).await;
    world.spend(checking, "2026-11-20", 50_000, home).await;
    world.spend(checking, "2026-12-05", 10_000, home).await;

    let need = world.still_need().await;

    assert!(need == usd(40_000), "the budget's unspent part is needed");
}

/// 5,000.00 in November and 100.00 from December, whose 100.00 is settled. A full edit of November's
/// values, as the plan page sends, makes December 5,000.00 again: nobody said that was paid.
#[tokio::test]
async fn an_edit_that_raises_next_months_amount_ends_its_settlement() {
    let (world, _) = holding().await;
    let home = world.expense("Home").await;
    let item = world
        .item(&outflow("Rent", 500_000, home, &monthly("2026-11-20")))
        .await;
    let less = json!({"amount": usd(10_000), "effective_from": "next_month"});
    world.edited(&item, &less).await;
    assert_eq!(world.marked_paid(&item, "2026-12").await, StatusCode::OK);

    let edit = json!({"amount": usd(500_000), "tier": "essentials"});
    let answer = world.edited(&item, &edit).await;

    let forecast = world.forecast().await;
    let settled = forecast["settled"].as_array().unwrap();
    assert!(
        settled.iter().all(|one| one["amount"] != usd(500_000)),
        "the forecast takes no amount nobody settled as paid"
    );
    assert_eq!(answer["settlements"], json!([]), "the answer shows it");
}

/// The months `item`, as an answer shows it, is settled for.
fn settled_months(item: &Value) -> Vec<&str> {
    let settlements = item["settlements"].as_array().unwrap();
    settlements
        .iter()
        .map(|one| one["month"].as_str().unwrap())
        .collect()
}

/// December's becomes a budget's, so what was said of December's bill goes, with its trace in the
/// audit log. November is still a bill and October is history.
#[tokio::test]
async fn a_bill_that_becomes_a_budget_next_month_keeps_what_was_settled_until_then() {
    let (world, _) = holding().await;
    let home = world.expense("Home").await;
    let item = world
        .item(&outflow("Upkeep", 50_000, home, &monthly("2026-09-20")))
        .await;
    for month in ["2026-10", "2026-11", "2026-12"] {
        assert_eq!(world.marked_paid(&item, month).await, StatusCode::OK);
    }

    let becomes = json!({"spending": "budget", "tier": "flexible", "effective_from": "next_month"});
    let answer = world.edited(&item, &becomes).await;

    assert_eq!(settled_months(&answer), ["2026-10", "2026-11"]);
    let audit = world
        .server
        .store
        .list_audit(&AuditFilter::default(), &PageRequest::default())
        .await
        .unwrap();
    assert!(
        audit.items[0]
            .changes
            .iter()
            .any(|(field, _)| field == "settlements"),
        "the audit entry says what went"
    );
}

/// Nobody settled what a one-off brings in, only what it cost. It has no spending kind either way.
#[tokio::test]
async fn a_one_off_that_becomes_income_ends_its_settlement() {
    let (world, _) = holding().await;
    let home = world.expense("Home").await;
    let refunds = world.category("Refunds", "income").await;
    let item = world
        .item(&outflow("Deposit", 50_000, home, &one_off_on("2026-12-10")))
        .await;
    assert_eq!(world.marked_paid(&item, "2026-12").await, StatusCode::OK);

    let becomes = json!({"direction": "inflow", "category": refunds});
    let answer = world.edited(&item, &becomes).await;

    assert_eq!(answer["settlements"], json!([]));
}

/// A new schedule says nothing of a month already over.
#[tokio::test]
async fn a_new_schedule_keeps_what_was_settled_before_this_month() {
    let (world, _) = holding().await;
    let home = world.expense("Home").await;
    let item = world
        .item(&outflow("Rent", 50_000, home, &monthly("2026-09-20")))
        .await;
    for month in ["2026-10", "2026-11", "2026-12"] {
        assert_eq!(world.marked_paid(&item, month).await, StatusCode::OK);
    }

    let answer = world
        .edited(&item, &json!({"schedule": monthly("2026-09-25")}))
        .await;

    assert_eq!(settled_months(&answer), ["2026-10"]);
}

/// 100.00 on 20 October, settled, is moved to 25 November at 5,000.00 and back. Nobody said 5,000.00
/// was paid, so nothing of October is settled any more, and last month's bill is asked about.
#[tokio::test]
async fn a_past_one_off_moved_away_and_back_is_no_longer_settled() {
    let (world, _) = holding().await;
    let home = world.expense("Home").await;
    let item = world
        .item(&outflow("Roof", 10_000, home, &one_off_on("2026-10-20")))
        .await;
    assert_eq!(world.marked_paid(&item, "2026-10").await, StatusCode::OK);

    let away = json!({"schedule": one_off_on("2026-11-25"), "amount": usd(500_000)});
    let moved = world.edited(&item, &away).await;
    let back = json!({"schedule": one_off_on("2026-10-20")});
    let returned = world.edited(&item, &back).await;

    assert!(settled_months(&moved).is_empty(), "moved away");
    assert!(settled_months(&returned).is_empty(), "moved back");
    assert_eq!(world.forecast().await["settled"], json!([]), "the forecast");
    assert!(
        world.still_need().await == usd(500_000),
        "what the plan now says is needed"
    );
}

/// An amount pending from next month is what its settlement was made on: another edit of this month
/// that leaves it alone leaves the settlement too.
#[tokio::test]
async fn an_edit_that_leaves_next_months_amount_alone_keeps_its_settlement() {
    let (world, _) = holding().await;
    let home = world.expense("Home").await;
    let other = world.expense("Other").await;
    let item = world
        .item(&outflow("Rent", 500_000, home, &monthly("2026-11-20")))
        .await;
    let less = json!({"amount": usd(10_000), "effective_from": "next_month"});
    world.edited(&item, &less).await;
    assert_eq!(world.marked_paid(&item, "2026-12").await, StatusCode::OK);

    let answer = world.edited(&item, &json!({"category": other})).await;

    assert_eq!(settled_months(&answer), ["2026-12"]);
}

/// A settlement stored on a budget's month, as an earlier release took one.
async fn stored_on_a_budget(world: &World, item: &Value) {
    let mut tx = world.server.store.begin().await.unwrap();
    tx.put_settlement(&SettlementRecord {
        item: item.as_str().unwrap().parse().unwrap(),
        month: "2026-12".parse().unwrap(),
        kind: SettlementKind::Paid,
        member: world.alice.member,
        agent: None,
        settled_at: noon("2026-11-15"),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// As when the settlement is refused: 400.00 of 500.00 is still needed, in every answer.
#[tokio::test]
async fn a_settlement_already_stored_on_a_budgets_month_is_ignored() {
    let (world, checking, home, item) = a_budget_from_december().await;
    stored_on_a_budget(&world, &item).await;
    world.server.clock.set(noon("2026-12-10"));
    world.balance(checking, "2026-12-09", 1_000_000).await;
    world.spend(checking, "2026-11-20", 50_000, home).await;
    world.spend(checking, "2026-12-05", 10_000, home).await;

    assert!(
        world.still_need().await == usd(40_000),
        "the unspent part is needed"
    );
    let forecast = world.forecast().await;
    assert_eq!(forecast["settled"], json!([]), "the forecast");
    let uri = "/api/v1/reports/plan-vs-actual?from=2026-12&months=1";
    let (status, text) = world.send(Method::GET, uri, &world.admin, None).await;
    assert_eq!(status, StatusCode::OK);
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["settled"], json!([]), "plan versus actual");
}

/// Nor does it come back to life when the month becomes a bill's: nobody settled that bill.
#[tokio::test]
async fn a_settlement_stored_on_a_budgets_month_ends_when_it_becomes_a_bill() {
    let (world, _, _, item) = a_budget_from_december().await;
    stored_on_a_budget(&world, &item).await;

    let becomes = json!({"spending": "bill", "effective_from": "next_month"});
    let answer = world.edited(&item, &becomes).await;

    assert_eq!(answer["settlements"], json!([]));
}
