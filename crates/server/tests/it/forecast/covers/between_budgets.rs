//! Covers from budgets that share a category, and in a household with two currencies.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::super::{World, monthly, outflow, usd, with, world};
use super::{cover, figures, from};

fn eur(minor_units: i64) -> Value {
    json!({"minor_units": minor_units, "currency": "EUR"})
}

/// The upkeep, 300.00 a quarter from 1 November, the garden, 100.00 a month on the 15th in the same
/// category, and a budget of 100.00 that is over by `big_over`, beside the overspent household.
struct Shared {
    checking: coffer_domain::ids::AccountId,
    home: coffer_domain::ids::CategoryId,
    upkeep: Value,
    garden: Value,
    big: Value,
}

impl World {
    async fn shared(&self, big_over: i64) -> Shared {
        let checking = self.overspent().await.checking;
        let home = self.expense("Home").await;
        let quarterly =
            json!({"type": "recurring", "every": 3, "unit": "months", "anchor_on": "2026-11-01"});
        let upkeep = outflow("Upkeep", 30_000, home, &quarterly);
        let garden = outflow("Garden", 10_000, home, &monthly("2026-11-15"));
        Shared {
            checking,
            home,
            upkeep: self.item(&with(upkeep, "spending", json!("budget"))).await,
            garden: self.item(&with(garden, "spending", json!("budget"))).await,
            big: self
                .spent_budget(checking, "Big", 10_000, 10_000 + big_over)
                .await,
        }
    }

    /// What free money says the plan still needs.
    async fn need(&self) -> i64 {
        let free = self.read("/api/v1/free-money").await;
        free["currencies"][0]["still_need"]["total"]["minor_units"]
            .as_i64()
            .unwrap()
    }
}

/// The garden lends its 100.00, then 100.00 is spent in the category: the upkeep still has its
/// whole 300.00, and the garden is over, which comes out of free money.
#[tokio::test]
async fn what_a_lender_overspends_beside_a_longer_budget_comes_from_free_money() {
    let world = world().await;
    let plan = world.shared(10_000).await;
    assert_eq!(world.free().await, 666_400);
    world
        .cover(&cover(&from(&plan.garden), &plan.big, 10_000))
        .await;
    assert_eq!((world.free().await, world.need().await), (676_400, 300_000));

    world
        .spend(plan.checking, "2026-11-10", 10_000, plan.home)
        .await;
    world.balance(plan.checking, "2026-11-10", 990_000).await;

    let buckets = world.read("/api/v1/buckets").await;
    assert_eq!(figures(&buckets, "Upkeep"), [30_000, 0, 30_000, 0]);
    assert_eq!(figures(&buckets, "Garden"), [0, 10_000, 0, 10_000]);
    assert_eq!((world.free().await, world.need().await), (666_400, 300_000));
}

/// 150.00 was spent, 100.00 of it the garden's: the upkeep has 250.00 left and lends them all.
#[tokio::test]
async fn a_longer_budget_beside_a_monthly_one_frees_all_it_lends() {
    let world = world().await;
    let plan = world.shared(25_000).await;
    world
        .spend(plan.checking, "2026-11-08", 15_000, plan.home)
        .await;
    assert_eq!(world.free().await, 681_400);
    world
        .cover(&cover(&from(&plan.upkeep), &plan.big, 25_000))
        .await;
    assert_eq!(world.free().await, 706_400);
}

/// 1,000.00 euros beside the dollars, with Lyon's 80.00 unspent and Paris 30.00 over its 100.00.
#[tokio::test]
async fn a_cover_stays_in_its_currency() {
    let world = world().await;
    let plan = world.overspent().await;
    let euros = world
        .account_with("Euros", "checking", "EUR", json!({}))
        .await;
    world.balance(euros, "2026-11-09", 100_000).await;
    let mut cities = Vec::new();
    for (name, planned, spent) in [("Paris", 10_000, 13_000), ("Lyon", 8_000, 0)] {
        let category = world.expense(name).await;
        let body = outflow(name, planned, category, &monthly("2026-11-01"));
        let body = with(body, "amount", eur(planned));
        cities.push(world.item(&with(body, "spending", json!("budget"))).await);
        if spent > 0 {
            world.spend(euros, "2026-11-07", spent, category).await;
        }
    }
    let [paris, lyon] = cities.as_slice() else {
        panic!("two budgets");
    };
    let free = async || {
        let answer = world.read("/api/v1/free-money").await;
        ["EUR", "USD"].map(|code| {
            let rows = answer["currencies"].as_array().unwrap();
            let row = rows.iter().find(|row| row["currency"] == code).unwrap();
            row["free_money"]["minor_units"].as_i64().unwrap()
        })
    };
    assert_eq!(free().await, [92_000, 706_400]);

    let across = [
        cover(&from(&plan.hobbies), paris, 3_000),
        with(
            cover(&from(&plan.hobbies), paris, 3_000),
            "amount",
            eur(3_000),
        ),
        cover(&from(lyon), paris, 3_000),
    ];
    for refused in &across {
        let (status, problem) = world.try_cover(refused).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problem["detail"],
            "a cover's source, bucket and amount must be in one currency"
        );
    }
    let within = with(cover(&from(lyon), paris, 3_000), "amount", eur(3_000));
    world.cover(&within).await;
    assert_eq!(free().await, [95_000, 706_400]);
    let restaurants = cover(&from(&plan.hobbies), &plan.restaurants, 6_400);
    assert_eq!(restaurants["amount"], usd(6_400));
    world.cover(&restaurants).await;
    assert_eq!(free().await, [95_000, 712_800]);
}
