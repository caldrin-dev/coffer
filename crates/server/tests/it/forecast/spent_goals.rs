//! A goal already spent can't be used for its next round by moving its dates, and what was spent on
//! a goal by the day it starts is said wherever it lowers what the goal needs (spec §8.9 R8a).

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::{AccountId, CategoryId};
use coffer_domain::policy::AccountLevel::Transactions;
use serde_json::{Value, json};

use super::{
    ITEMS, World, caution, goal_schedule, kinds, monthly, noon, on, outflow, usd, with, world,
};

const SPENT: &str = "This goal was already spent. Make a new goal for the next round, and leave \
                     this one as it is.";
const CAUTION: &str = "goal_spent_by_start";

/// Goals read on 3 August 2027, with 10,000.00 in the bank. Each runs from 1 February 2026 to
/// 1 February 2027 until it is moved.
struct Household {
    world: World,
    checking: AccountId,
    travel: CategoryId,
}

async fn household() -> Household {
    let world = world().await;
    world.server.clock.set(noon("2027-08-03"));
    let checking = world
        .account_with("Checking", "checking", "USD", json!({}))
        .await;
    world.balance(checking, "2027-08-03", 1_000_000).await;
    let travel = world.expense("Travel").await;
    Household {
        world,
        checking,
        travel,
    }
}

impl Household {
    /// The id of a goal of `target` with `spent` linked to it, each on its day.
    async fn goal(&self, target: i64, spent: &[(&str, i64)]) -> Value {
        let schedule = goal_schedule("2026-02-01", "2027-02-01");
        let goal = outflow("Trip", target, self.travel, &schedule);
        let id = self.world.item(&goal).await;
        for &(on, minor_units) in spent {
            self.world
                .spend_linked(self.checking, on, minor_units, self.travel, &id)
                .await;
        }
        id
    }

    /// What a patch of the goal answers: its status, and the item or the refusal.
    async fn patch(&self, goal: &Value, body: &Value) -> (StatusCode, Value) {
        let uri = format!("{ITEMS}/{}", goal.as_str().unwrap());
        let (status, text) = self
            .world
            .send(Method::PATCH, &uri, &self.world.admin, Some(body))
            .await;
        (status, serde_json::from_str(&text).unwrap())
    }

    async fn allowed(&self, case: &str, goal: &Value, body: &Value) {
        let (status, answered) = self.patch(goal, body).await;
        assert_eq!(status, StatusCode::OK, "{case}: must be allowed");
        let read = self.item(goal).await;
        assert!(answered == read, "{case}: must answer as a read does");
    }

    async fn refused(&self, case: &str, goal: &Value, body: &Value) {
        let before = self.item(goal).await;
        let (status, problem) = self.patch(goal, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{case}: must be refused");
        assert_eq!(problem["code"], "conflict", "{case}");
        assert_eq!(problem["detail"], SPENT, "{case}");
        assert!(self.item(goal).await == before, "{case}: nothing changes");
    }

    async fn read(&self, uri: &str) -> Value {
        let (status, text) = self
            .world
            .send(Method::GET, uri, &self.world.admin, None)
            .await;
        assert_eq!(status, StatusCode::OK, "the read must succeed");
        serde_json::from_str(&text).unwrap()
    }

    async fn item(&self, goal: &Value) -> Value {
        self.read(&format!("{ITEMS}/{}", goal.as_str().unwrap()))
            .await
    }

    /// That the forecast, free money, the buckets and the goal's own answer all say `amount` was
    /// spent on the only goal by its start, or all say nothing for 0.
    async fn assert_said(&self, case: &str, goal: &Value, amount: i64) {
        let item = self.item(goal).await;
        assert_eq!(item["goal"]["spent_by_start"], usd(amount), "{case}: item");
        for uri in ["/api/v1/forecast", "/api/v1/free-money", "/api/v1/buckets"] {
            let answer = self.read(uri).await;
            if amount == 0 {
                let said = kinds(&answer, "cautions").contains(&CAUTION.to_owned());
                assert!(!said, "{case}: {uri} must say nothing");
                continue;
            }
            let found = caution(&answer, CAUTION);
            assert_eq!(found["goal"]["id"], *goal, "{case}: {uri}");
            assert_eq!(found["amount"], usd(amount), "{case}: {uri}");
            assert_eq!(answer["status"], "provisional", "{case}: {uri}");
        }
    }
}

fn moved(start_on: &str, due_on: &str) -> Value {
    json!({ "schedule": goal_schedule(start_on, due_on) })
}

fn next_round() -> Value {
    moved("2027-02-01", "2028-02-02")
}

fn completed(is: bool) -> Value {
    let schedule = goal_schedule("2026-02-01", "2027-02-01");
    json!({ "schedule": with(schedule, "completed", json!(is)) })
}

/// The next round is a goal of its own: 183 of its 366 days are gone, so half is set aside. The
/// spent one's last month reads as it did.
#[tokio::test]
async fn a_spent_goal_is_not_started_again_and_a_new_one_counts_from_nothing() {
    let home = household().await;
    let spent = home.goal(300_000, &[("2027-01-20", 300_000)]).await;
    let last_month = "/api/v1/buckets?month=2027-01";
    let before = home.read(last_month).await;

    home.refused("a later start", &spent, &next_round()).await;
    let schedule = goal_schedule("2027-02-01", "2028-02-02");
    let next = outflow("Next trip", 300_000, home.travel, &schedule);
    let next = home.world.item(&next).await;

    let progress = home.item(&next).await["goal"].clone();
    assert_eq!(progress["set_aside"], usd(150_000));
    assert_eq!(progress["remaining"], usd(300_000));
    assert_eq!(home.item(&spent).await["goal"]["set_aside"], usd(0));
    let free = home.read("/api/v1/free-money").await;
    assert_eq!(free["currencies"][0]["free_money"], usd(850_000));
    let after = home.read(last_month).await;
    let of_spent = |month: &Value| {
        let goals = month["goals"].as_array().unwrap();
        goals.iter().find(|one| one["item"] == spent).cloned()
    };
    assert!(of_spent(&before).is_some(), "the month has the spent goal");
    assert!(of_spent(&after) == of_spent(&before), "it reads as before");
}

#[tokio::test]
async fn a_wholly_spent_goal_gets_no_later_date_whatever_else_changes() {
    let home = household().await;
    let goal = home.goal(120_000, &[("2027-01-20", 120_000)]).await;
    let raised = with(next_round(), "amount", usd(240_000));
    for (case, body) in [
        ("only a later start", moved("2026-02-02", "2027-02-01")),
        ("only a later due date", moved("2026-02-01", "2028-02-01")),
        (
            "due later, started earlier",
            moved("2026-01-01", "2027-02-02"),
        ),
        ("a higher amount with it", raised),
    ] {
        home.refused(case, &goal, &body).await;
    }
    for (case, body) in [
        ("another name", json!({"name": "Old trip"})),
        ("the same dates", moved("2026-02-01", "2027-02-01")),
        ("earlier dates", moved("2026-01-15", "2027-01-31")),
        ("a higher amount", json!({"amount": usd(130_000)})),
    ] {
        home.allowed(case, &goal, &body).await;
    }
    // 1,200.00 of 1,300.00 now: spent only against the lower amount sent with the dates.
    let lowered = with(next_round(), "amount", usd(120_000));
    home.refused("a lower amount with it", &goal, &lowered)
        .await;
}

#[tokio::test]
async fn a_completed_goal_with_anything_counted_on_it_gets_no_later_date() {
    let home = household().await;
    let partly = home.goal(120_000, &[("2027-01-20", 50_000)]).await;
    home.allowed("completed", &partly, &completed(true)).await;
    home.refused("completed, then moved", &partly, &next_round())
        .await;

    let wholly = home.goal(120_000, &[("2027-01-20", 120_000)]).await;
    home.allowed("completed", &wholly, &completed(true)).await;
    home.allowed("reopened alone", &wholly, &completed(false))
        .await;
    home.refused("reopened, then moved", &wholly, &next_round())
        .await;

    let unspent = home.goal(120_000, &[]).await;
    home.allowed("completed", &unspent, &completed(true)).await;
    home.allowed("nothing counted on it", &unspent, &next_round())
        .await;
}

/// A cover took from the goal while it was saving, and then it was completed.
#[tokio::test]
async fn a_completed_goal_a_cover_drew_on_gets_no_later_date() {
    let home = household().await;
    let goal = home.goal(120_000, &[]).await;
    let still_saving = moved("2026-02-01", "2028-02-01");
    home.allowed("unspent", &goal, &still_saving).await;
    let hobbies = home.world.expense("Hobbies").await;
    let budget = outflow("Hobbies", 10_000, hobbies, &monthly("2027-08-01"));
    let budget = with(budget, "spending", json!("budget"));
    let budget = home.world.item(&budget).await;
    home.world
        .spend(home.checking, "2027-08-02", 40_000, hobbies)
        .await;
    let cover = json!({
        "from": {"kind": "bucket", "item": goal},
        "to": budget,
        "amount": usd(30_000),
        "confirmed": true,
    });
    home.world
        .admin_send(Method::POST, "/api/v1/covers", &cover)
        .await;
    home.allowed("completed", &goal, &completed(true)).await;
    home.refused("drawn on, then moved", &goal, &next_round())
        .await;
}

#[tokio::test]
async fn a_partly_spent_goal_moved_later_says_what_was_spent_by_its_start() {
    let home = household().await;
    let goal = home.goal(120_000, &[("2027-01-20", 110_000)]).await;
    home.assert_said("before it moves", &goal, 0).await;

    let due_first = moved("2026-02-01", "2028-02-02");
    home.allowed("the due date first", &goal, &due_first).await;
    home.assert_said("only the due date moved", &goal, 0).await;
    home.allowed("then the start", &goal, &next_round()).await;
    home.assert_said("both moved", &goal, 110_000).await;

    for (case, start_on, said) in [
        ("started on the day of the purchase", "2027-01-20", 110_000),
        ("started the day before it", "2027-01-19", 0),
    ] {
        home.allowed(case, &goal, &moved(start_on, "2028-02-02"))
            .await;
        home.assert_said(case, &goal, said).await;
    }

    home.allowed("back to the next round", &goal, &next_round())
        .await;
    let done = goal_schedule("2027-02-01", "2028-02-02");
    let done = json!({ "schedule": with(done, "completed", json!(true)) });
    home.allowed("completed", &goal, &done).await;
    home.assert_said("completed", &goal, 0).await;
}

/// The caution's two ways out: a new goal for this round with this one completed, or, when the
/// spending is this goal's own, a start before the first purchase. Before a later one is not enough.
#[tokio::test]
async fn following_either_advice_of_the_caution_clears_it() {
    let home = household().await;
    let spent = [("2027-01-10", 50_000), ("2027-01-20", 60_000)];

    let earlier_round = home.goal(120_000, &spent).await;
    home.allowed("moved", &earlier_round, &next_round()).await;
    home.assert_said("moved", &earlier_round, 110_000).await;
    let next = home.goal(120_000, &[]).await;
    let done = goal_schedule("2027-02-01", "2028-02-02");
    let done = json!({ "schedule": with(done, "completed", json!(true)) });
    home.allowed("completed", &earlier_round, &done).await;
    home.assert_said("new goal, old completed", &next, 0).await;

    let own = home.goal(120_000, &spent).await;
    home.allowed("moved", &own, &next_round()).await;
    let before_the_last = moved("2027-01-19", "2028-02-02");
    home.allowed("before the last", &own, &before_the_last)
        .await;
    home.assert_said("before the last purchase", &own, 50_000)
        .await;
    let before_the_first = moved("2027-01-09", "2028-02-02");
    home.allowed("before the first", &own, &before_the_first)
        .await;
    home.assert_said("before the first purchase", &own, 0).await;
}

/// 1,500.00 went before the goal of 1,200.00 started: it lowers the need by 1,200.00 only.
#[tokio::test]
async fn what_is_said_is_never_more_than_the_goals_amount() {
    let home = household().await;
    let goal = home.goal(120_000, &[("2026-01-20", 150_000)]).await;
    home.assert_said("overspent early", &goal, 120_000).await;
}

/// 300.00 of 1,200.00 came back after the new start: 900.00 of the early spending still counts.
#[tokio::test]
async fn a_refund_lowers_what_is_spent_and_what_is_said() {
    let home = household().await;
    let spent = [("2027-01-20", 120_000), ("2027-02-10", -30_000)];
    let goal = home.goal(120_000, &spent).await;
    home.allowed("spent below its amount", &goal, &next_round())
        .await;
    home.assert_said("part came back", &goal, 90_000).await;
    home.world
        .spend_linked(home.checking, "2027-02-11", -90_000, home.travel, &goal)
        .await;
    home.assert_said("all came back", &goal, 0).await;
}

/// What a balance doesn't show yet counts on no goal, so it refuses nothing, and is said once shown.
#[tokio::test]
async fn a_purchase_newer_than_the_balance_is_said_once_the_balance_shows_it() {
    let home = household().await;
    let new_card = home
        .world
        .account_with("New", "checking", "USD", json!({}))
        .await;
    home.world.balance(new_card, "2027-01-10", 500_000).await;
    let goal = home.goal(120_000, &[]).await;
    home.world
        .spend_linked(new_card, "2027-01-20", 120_000, home.travel, &goal)
        .await;
    home.allowed("not counted yet", &goal, &next_round()).await;
    home.assert_said("not shown", &goal, 0).await;
    home.world.balance(new_card, "2027-08-03", 380_000).await;
    home.assert_said("shown", &goal, 120_000).await;
}

/// The amount may be of an account the token can't read, so it is told neither by the goal's answer
/// nor by any read that carries the forecast's cautions.
#[tokio::test]
async fn a_token_short_of_one_account_is_told_nothing_of_it() {
    let home = household().await;
    let other = home
        .world
        .account_with("Joint", "checking", "USD", json!({}))
        .await;
    home.world.balance(other, "2027-08-03", 100).await;
    let goal = home.goal(120_000, &[("2027-01-20", 110_000)]).await;
    home.allowed("moved", &goal, &next_round()).await;
    home.assert_said("to who reads every account", &goal, 110_000)
        .await;
    let partial = home
        .world
        .token(Scope::Read, vec![on(home.checking, Transactions)])
        .await;

    let uri = format!("{ITEMS}/{}", goal.as_str().unwrap());
    let (status, text) = home.world.send(Method::GET, &uri, &partial, None).await;
    assert_eq!(status, StatusCode::OK, "it sees the goal");
    let item: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(item["goal"], Value::Null);
    for uri in ["/api/v1/forecast", "/api/v1/free-money", "/api/v1/buckets"] {
        let (status, _) = home.world.send(Method::GET, uri, &partial, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
}

/// Spending in another currency lowers no need, so it neither refuses nor is said here.
#[tokio::test]
async fn spending_in_another_currency_changes_neither() {
    let home = household().await;
    let euros = home
        .world
        .account_with("Euros", "checking", "EUR", json!({}))
        .await;
    home.world.balance(euros, "2027-08-03", 500_000).await;
    let goal = home.goal(120_000, &[]).await;
    home.world
        .force_linked(euros, "2027-01-20", 120_000, home.travel, &goal)
        .await;
    home.allowed("moved", &goal, &next_round()).await;
    home.assert_said("moved", &goal, 0).await;
}

/// A goal spent, completed, reopened and moved, in each of the 24 orders: whatever was allowed, an
/// open goal whose need is lowered by what was spent by its start says so, and no other does.
#[tokio::test]
async fn in_any_order_early_spending_lowers_a_need_only_with_the_caution() {
    let home = household().await;
    let mut orders = Vec::new();
    for a in 0..4 {
        for b in (0..4).filter(|b| *b != a) {
            for c in (0..4).filter(|c| ![a, b].contains(c)) {
                orders.push([a, b, c, 6 - a - b - c]);
            }
        }
    }
    let mut goals = Vec::new();
    for (index, order) in orders.iter().enumerate() {
        // Half are spent whole and half in part.
        let spent = if index % 2 == 0 { 120_000 } else { 70_000 };
        let goal = home.goal(120_000, &[]).await;
        for step in order {
            let schedule = home.item(&goal).await["schedule"].clone();
            let complete = |is: bool| with(schedule.clone(), "completed", json!(is));
            let schedule = match step {
                0 => {
                    home.world
                        .spend_linked(home.checking, "2027-01-20", spent, home.travel, &goal)
                        .await;
                    continue;
                }
                1 => complete(true),
                2 => complete(false),
                _ => {
                    let later = with(schedule, "start_on", json!("2027-02-01"));
                    with(later, "due_on", json!("2028-02-02"))
                }
            };
            let (status, _) = home.patch(&goal, &json!({ "schedule": schedule })).await;
            let expected = [StatusCode::OK, StatusCode::CONFLICT];
            assert!(expected.contains(&status), "order {order:?}: {status}");
        }
        goals.push((format!("order {order:?}"), goal, spent));
    }
    let forecast = home.read("/api/v1/forecast").await;
    let mut said_of_some = false;
    for (case, goal, spent) in goals {
        let schedule = home.item(&goal).await["schedule"].clone();
        let early = schedule["start_on"] == "2027-02-01" && schedule["completed"] == false;
        let mut cautions = forecast["cautions"].as_array().unwrap().iter();
        let said = cautions.find(|one| one["kind"] == CAUTION && one["goal"]["id"] == goal);
        let expected = early.then(|| usd(spent));
        assert!(
            said.map(|one| one["amount"].clone()) == expected,
            "{case}: the caution must match"
        );
        said_of_some |= early;
    }
    assert!(said_of_some, "some order moves the goal");
}
