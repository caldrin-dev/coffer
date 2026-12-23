//! A goal's progress on the planned items API: what it accrued, set aside, spent and has left, for
//! a token that reads every account, and nothing of it for one that doesn't.

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::AccountId;
use coffer_domain::policy::AccountLevel::Transactions;
use coffer_server::secrets::SecretToken;
use serde_json::{Value, json};

use super::{ITEMS, World, all, goal_schedule, monthly, noon, on, outflow, usd, world};

impl World {
    /// 10 November 2026, with a trip of 730.00 over a year, 118 of whose 365 days are gone, and
    /// 36.00 spent on it from the account answered beside its id.
    async fn trip(&self) -> (AccountId, String) {
        self.server.clock.set(noon("2026-11-10"));
        let checking = self
            .account_with("Checking", "checking", "USD", json!({}))
            .await;
        self.balance(checking, "2026-11-09", 1_000_000).await;
        let travel = self.expense("Travel").await;
        let schedule = goal_schedule("2026-07-15", "2027-07-15");
        let trip = self.item(&outflow("Trip", 73_000, travel, &schedule)).await;
        self.spend_linked(checking, "2026-11-08", 3_600, travel, &trip)
            .await;
        (checking, trip.as_str().unwrap().to_owned())
    }

    /// The planned items API's answer at `path`, which must be 200.
    async fn plan_items_as(&self, token: &SecretToken, path: &str) -> Value {
        let (status, text) = self
            .send(Method::GET, &format!("{ITEMS}{path}"), token, None)
            .await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    }
}

fn progress(accrued: i64, set_aside: i64, spent: i64, remaining: i64) -> Value {
    json!({
        "accrued": usd(accrued),
        "set_aside": usd(set_aside),
        "spent": usd(spent),
        "remaining": usd(remaining),
        "drawn": usd(0),
        "short": usd(0),
    })
}

#[tokio::test]
async fn a_goal_answers_its_progress() {
    let world = world().await;
    let (_, trip) = world.trip().await;
    let expected = progress(23_600, 20_000, 3_600, 69_400);

    let one = world.plan_items_as(&world.admin, &format!("/{trip}")).await;
    assert_eq!(one["goal"], expected);
    let listed = world.plan_items_as(&world.admin, "").await;
    assert_eq!(listed["items"][0]["goal"], expected);

    let (status, text) = world
        .send(
            Method::PATCH,
            &format!("{ITEMS}/{trip}"),
            &world.admin,
            Some(&json!({"name": "Summer trip"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let changed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(changed["goal"], expected, "a change answers it too");
}

#[tokio::test]
async fn a_new_goal_has_spent_nothing_and_a_completed_one_sets_nothing_aside() {
    let world = world().await;
    world.server.clock.set(noon("2026-11-10"));
    let travel = world.expense("Travel").await;
    let mut schedule = goal_schedule("2026-07-15", "2027-07-15");

    let new = world
        .admin_send(
            Method::POST,
            ITEMS,
            &outflow("Trip", 73_000, travel, &schedule),
        )
        .await;
    assert_eq!(new["goal"], progress(23_600, 23_600, 0, 73_000));

    schedule["completed"] = json!(true);
    let done = world
        .admin_send(
            Method::POST,
            ITEMS,
            &outflow("Done", 73_000, travel, &schedule),
        )
        .await;
    assert_eq!(done["goal"], progress(23_600, 0, 0, 73_000));
}

#[tokio::test]
async fn anything_but_a_goal_has_no_progress() {
    let world = world().await;
    let home = world.expense("Rent").await;
    let rent = world
        .admin_send(
            Method::POST,
            ITEMS,
            &outflow("Rent", 100, home, &monthly("2026-11-05")),
        )
        .await;
    assert_eq!(rent["goal"], Value::Null);
}

/// What was spent may be on an account the token can't read, so it gets no progress at all rather
/// than one that would change with it.
#[tokio::test]
async fn a_token_short_of_every_account_gets_no_progress() {
    let world = world().await;
    let (_, trip) = world.trip().await;
    let other = world
        .account_with("Joint", "checking", "USD", json!({}))
        .await;
    world.balance(other, "2026-11-09", 100).await;
    let partial = world
        .token(Scope::Read, vec![on(other, Transactions)])
        .await;
    let full = world.token(Scope::Read, vec![all(Transactions)]).await;

    let one = world.plan_items_as(&partial, &format!("/{trip}")).await;
    assert_eq!(one["name"], "Trip", "it sees the goal");
    assert_eq!(one["goal"], Value::Null);
    let listed = world.plan_items_as(&partial, "").await;
    assert_eq!(listed["items"][0]["goal"], Value::Null);

    let one = world.plan_items_as(&full, &format!("/{trip}")).await;
    assert_eq!(one["goal"]["spent"], usd(3_600));
}
