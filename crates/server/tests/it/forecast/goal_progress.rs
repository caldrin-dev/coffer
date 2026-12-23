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
        "other_currencies": [],
        "remaining": usd(remaining),
        "drawn": usd(0),
        "short": usd(0),
    })
}

/// Planned in dollars in October and in yen from November. An October purchase is held to October's
/// dollars: one in yen is refused, and one in dollars counts in October and is said apart, never
/// counted, wherever the goal is read in yen.
#[tokio::test]
async fn a_purchase_is_held_to_the_currency_its_own_month_planned() {
    let world = world().await;
    let mut accounts = Vec::new();
    for currency in ["USD", "JPY"] {
        let account = world
            .account_with(currency, "checking", currency, json!({}))
            .await;
        world.balance(account, "2026-10-31", 1_000_000).await;
        accounts.push(account);
    }
    let travel = world.expense("Travel").await;
    world.server.clock.set(noon("2026-10-01"));
    let schedule = goal_schedule("2026-07-15", "2027-07-15");
    let trip = world
        .item(&outflow("Trip", 73_000, travel, &schedule))
        .await;
    world.server.clock.set(noon("2026-11-10"));
    let yen = |minor_units: i64| json!({"minor_units": minor_units, "currency": "JPY"});
    let uri = format!("{ITEMS}/{}", trip.as_str().unwrap());
    world
        .admin_send(Method::PATCH, &uri, &json!({"amount": yen(100_000)}))
        .await;

    let expected = [StatusCode::OK, StatusCode::UNPROCESSABLE_ENTITY];
    for (account, expected) in accounts.into_iter().zip(expected) {
        let bought = world.manual(account, "2026-10-20", -3_600).await;
        let splits = json!([{"category": travel, "minor_units": -3_600, "goal": trip}]);
        let uri = format!("/api/v1/transactions/{}", bought.as_str().unwrap());
        let (status, _) = world
            .send(
                Method::PATCH,
                &uri,
                &world.admin,
                Some(&json!({"splits": splits})),
            )
            .await;
        assert_eq!(status, expected);
    }

    let answer = async |uri: &str| -> Value {
        let (status, text) = world.send(Method::GET, uri, &world.admin, None).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    };
    let item = answer(&uri).await;
    let forecast = answer("/api/v1/forecast").await;
    let november = answer("/api/v1/buckets").await;
    for (case, goal) in [
        ("the plan item", &item["goal"]),
        ("the forecast's line", &forecast["items"][0]["goal"]),
        ("November's bucket", &november["goals"][0]),
    ] {
        assert!(goal["spent"] == yen(0), "{case}: no yen were spent");
        assert!(
            goal["other_currencies"] == json!([usd(3_600)]),
            "{case}: the dollars are said"
        );
    }
    let october = answer("/api/v1/buckets?month=2026-10").await;
    assert_eq!(october["goals"][0]["spent"], usd(3_600));
    assert_eq!(october["goals"][0]["other_currencies"], json!([]));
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

/// 3,000.00 spent on a trip by October, then started again for another 3,000.00: halfway, 1,500.00
/// is set aside and all of it remains, wherever it is read.
#[tokio::test]
async fn a_goal_started_again_leaves_out_what_the_last_round_spent() {
    let world = world().await;
    world.server.clock.set(noon("2026-11-10"));
    let checking = world
        .account_with("Checking", "checking", "USD", json!({}))
        .await;
    for day in ["2026-10-30", "2026-10-31", "2026-11-09"] {
        world.balance(checking, day, 1_000_000).await;
    }
    let travel = world.expense("Travel").await;
    let first = goal_schedule("2026-01-01", "2026-10-15");
    let trip = world.item(&outflow("Trip", 300_000, travel, &first)).await;
    world
        .spend_linked(checking, "2026-10-10", 300_000, travel, &trip)
        .await;
    let uri = format!("{ITEMS}/{}", trip.as_str().unwrap());

    // Ten days each side of 10 November.
    let again = json!({"schedule": goal_schedule("2026-10-31", "2026-11-20")});
    let changed = world.admin_send(Method::PATCH, &uri, &again).await;

    let expected = progress(150_000, 150_000, 0, 300_000);
    assert_eq!(changed["goal"], expected, "the answer to the change");
    let read = world.plan_items_as(&world.admin, "").await;
    assert_eq!(read["items"][0]["goal"], expected, "a later read");
    let answer = async |uri: &str| -> Value {
        let (status, text) = world.send(Method::GET, uri, &world.admin, None).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str(&text).unwrap()
    };
    let free = answer("/api/v1/free-money").await;
    assert_eq!(free["currencies"][0]["set_aside"], usd(150_000));
    let now = answer("/api/v1/buckets").await;
    assert_eq!(now["goals"][0]["remaining"], usd(300_000));
    let october = answer("/api/v1/buckets?month=2026-10").await;
    assert_eq!(october["goals"][0]["spent"], usd(0), "it began on the 31st");

    // What the new round buys counts.
    world
        .spend_linked(checking, "2026-10-31", 10_000, travel, &trip)
        .await;
    let read = world.plan_items_as(&world.admin, "").await;
    assert_eq!(
        read["items"][0]["goal"],
        progress(150_000, 140_000, 10_000, 290_000)
    );
}

/// Started again from the first of a month still to come: nothing counts yet, today or in the
/// answer to the change, and a finished month keeps the round it held.
#[tokio::test]
async fn a_goal_to_start_again_later_has_spent_nothing_and_keeps_its_past_months() {
    let world = world().await;
    let (_, trip) = world.trip().await;
    world.server.clock.set(noon("2026-12-10"));

    let again = json!({"schedule": goal_schedule("2027-01-01", "2027-12-31")});
    let changed = world
        .admin_send(Method::PATCH, &format!("{ITEMS}/{trip}"), &again)
        .await;

    assert_eq!(changed["goal"], progress(0, 0, 0, 73_000));
    let uri = "/api/v1/buckets?month=2026-11";
    let (_, text) = world.send(Method::GET, uri, &world.admin, None).await;
    let november: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(november["goals"][0]["spent"], usd(3_600));
    assert_eq!(november["goals"][0]["remaining"], usd(69_400));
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
