//! `/api/v1/covers` through the real router (money redesign §4.6, §10.2, §10.7): what a cover moves
//! in every answer that reads the plan, that taking it back restores them all, what is refused, and
//! which day and month it belongs to.

use axum::http::{Method, StatusCode};
use coffer_domain::audit::{AuditChanges, AuditValue};
use coffer_domain::identity::Scope;
use coffer_domain::ids::{AccountId, CoverId, PlannedItemId};
use coffer_domain::policy::AccountLevel::{Balances, Transactions, Write};
use coffer_store::{AuditFilter, CoverRecord, PageRequest};
use serde_json::{Value, json};

use crate::mcp::{Answer, tool};

use super::{
    ITEMS, SETTINGS, World, all, goal_schedule, line, monthly, noon, on, outflow, usd, with, world,
};

mod between_budgets;
mod finished_months;
mod later_changes;
mod unused;

const COVERS: &str = "/api/v1/covers";
/// Every answer a cover changes.
const ANSWERS: [&str; 5] = [
    "/api/v1/buckets",
    "/api/v1/free-money",
    "/api/v1/forecast",
    "/api/v1/cash-projection",
    ITEMS,
];

/// The ids of the household's planned items, and its account.
struct Plan {
    checking: AccountId,
    rent: Value,
    groceries: Value,
    restaurants: Value,
    cafes: Value,
    hobbies: Value,
    trip: Value,
}

pub(super) fn from(item: &Value) -> Value {
    json!({"kind": "bucket", "item": item})
}

fn fund() -> Value {
    json!({"kind": "emergency_fund"})
}

pub(super) fn cover(from: &Value, to: &Value, minor_units: i64) -> Value {
    json!({"from": from, "to": to, "amount": usd(minor_units)})
}

fn confirmed(cover: Value) -> Value {
    with(cover, "confirmed", json!(true))
}

/// The entry called `name` of `answer`'s `list`.
fn named<'a>(answer: &'a Value, list: &str, name: &str) -> &'a Value {
    let entries = answer[list].as_array().unwrap();
    entries.iter().find(|entry| entry["name"] == name).unwrap()
}

/// Planned, spent, left and over of the bucket called `name`.
fn figures(buckets: &Value, name: &str) -> [i64; 4] {
    let bucket = named(buckets, "buckets", name);
    ["planned", "spent", "left", "over"].map(|field| bucket[field]["minor_units"].as_i64().unwrap())
}

fn free_minor(free_money: &Value) -> i64 {
    free_money["currencies"][0]["free_money"]["minor_units"]
        .as_i64()
        .unwrap()
}

/// The value of `field` in `changes`, before and after.
fn change(changes: &AuditChanges, field: &str) -> (AuditValue, AuditValue) {
    let (_, change) = changes.iter().find(|(name, _)| *name == field).unwrap();
    (change.before.clone(), change.after.clone())
}

impl World {
    /// 10 November 2026 with 10,000.00 in checking. Rent of 2,000.00 on the 20th, groceries of
    /// 600.00 (essentials) and hobbies of 100.00, nothing spent on any; restaurants of 300.00 and
    /// cafes of 50.00, each 64.00 over; and a trip of 730.00 with 236.00 to have set aside.
    async fn overspent(&self) -> Plan {
        self.server.clock.set(noon("2026-11-10"));
        let checking = self
            .account_with("Checking", "checking", "USD", json!({}))
            .await;
        self.balance(checking, "2026-11-09", 1_000_000).await;
        let home = self.expense("Rent").await;
        let rent = self
            .item(&outflow("Rent", 200_000, home, &monthly("2026-11-20")))
            .await;
        let travel = self.expense("Travel").await;
        let year = goal_schedule("2026-07-15", "2027-07-15");
        let trip = self.item(&outflow("Trip", 73_000, travel, &year)).await;
        let food = self.expense("Groceries").await;
        let groceries = outflow("Groceries", 60_000, food, &monthly("2026-11-01"));
        let groceries = with(groceries, "spending", json!("budget"));
        let groceries = self
            .item(&with(groceries, "tier", json!("essentials")))
            .await;
        Plan {
            checking,
            rent,
            groceries,
            restaurants: self
                .spent_budget(checking, "Restaurants", 30_000, 36_400)
                .await,
            cafes: self.spent_budget(checking, "Cafes", 5_000, 11_400).await,
            hobbies: self.spent_budget(checking, "Hobbies", 10_000, 0).await,
            trip,
        }
    }

    /// A flexible monthly budget in a category of its own, with `spent` spent on 7 November.
    pub(super) async fn spent_budget(
        &self,
        account: AccountId,
        name: &str,
        minor_units: i64,
        spent: i64,
    ) -> Value {
        let category = self.expense(name).await;
        let body = outflow(name, minor_units, category, &monthly("2026-11-01"));
        let id = self.item(&with(body, "spending", json!("budget"))).await;
        if spent > 0 {
            self.spend(account, "2026-11-07", spent, category).await;
        }
        id
    }

    /// What `path` answers, which must be 200.
    pub(super) async fn read(&self, path: &str) -> Value {
        let (status, text) = self.send(Method::GET, path, &self.admin, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        serde_json::from_str(&text).unwrap()
    }

    async fn answers(&self) -> Vec<Value> {
        let mut found = Vec::new();
        for path in ANSWERS {
            found.push(self.read(path).await);
        }
        found
    }

    async fn free(&self) -> i64 {
        free_minor(&self.read("/api/v1/free-money").await)
    }

    async fn try_cover(&self, body: &Value) -> (StatusCode, Value) {
        let (status, text) = self
            .send(Method::POST, COVERS, &self.admin, Some(body))
            .await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Makes a cover, which must succeed.
    pub(super) async fn cover(&self, body: &Value) -> Value {
        let (status, made) = self.try_cover(body).await;
        assert_eq!(status, StatusCode::CREATED);
        made
    }

    async fn take_back(&self, cover: &Value) -> StatusCode {
        let path = format!("{COVERS}/{}", cover["id"].as_str().unwrap());
        self.send(Method::DELETE, &path, &self.admin, None).await.0
    }

    async fn delete_item(&self, item: &Value) -> StatusCode {
        let path = format!("{ITEMS}/{}", item.as_str().unwrap());
        self.send(Method::DELETE, &path, &self.admin, None).await.0
    }

    async fn covers(&self, query: &str) -> Vec<Value> {
        let list = self.read(&format!("{COVERS}{query}")).await;
        list["items"].as_array().unwrap().clone()
    }

    /// The action and changes of each audit entry of `entity`, newest first.
    async fn audited(&self, entity: &str) -> Vec<(String, AuditChanges)> {
        let filter = AuditFilter {
            entity_type: Some(entity.into()),
            ..AuditFilter::default()
        };
        let store = &self.server.store;
        let page = store.list_audit(&filter, &PageRequest::default()).await;
        let events = page.unwrap().items;
        events
            .into_iter()
            .map(|event| (event.action, event.changes))
            .collect()
    }
}

#[tokio::test]
async fn a_cover_moves_every_answer_and_taking_it_back_restores_them() {
    let world = world().await;
    let plan = world.overspent().await;
    let before = world.answers().await;
    // 10,000.00 less rent, groceries, hobbies and the trip.
    assert_eq!(free_minor(&before[1]), 706_400);

    let made = world
        .cover(&cover(&from(&plan.hobbies), &plan.restaurants, 6_400))
        .await;

    assert_eq!(made["month"], "2026-11");
    assert_eq!(made["on"], "2026-11-10");
    assert_eq!(made["from"], from(&plan.hobbies));
    assert_eq!(made["to"], plan.restaurants);
    assert_eq!(made["amount"], usd(6_400));
    assert_eq!(world.covers("").await, std::slice::from_ref(&made));
    let after = world.answers().await;
    let [buckets, free, forecast, projection, _] = after.as_slice() else {
        panic!("five answers");
    };
    let hobbies = named(buckets, "buckets", "Hobbies");
    assert_eq!(hobbies["planned"], usd(3_600));
    assert_eq!(hobbies["left"], usd(3_600));
    assert_eq!(hobbies["covered_out"], usd(6_400));
    assert_eq!(hobbies["covers"], json!([made["id"]]));
    let restaurants = named(buckets, "buckets", "Restaurants");
    assert_eq!(restaurants["planned"], usd(36_400));
    assert_eq!(restaurants["covered_in"], usd(6_400));
    assert_eq!(restaurants["over"], usd(0));
    assert_eq!(free_minor(free), 712_800);
    assert_eq!(buckets["totals"][0]["free_money"], usd(712_800));
    assert_eq!(line(forecast, "Hobbies")["covered"], usd(-6_400));
    let first_day = |answer: &Value| {
        answer["currencies"][0]["days"][0]["projected"]["minor_units"]
            .as_i64()
            .unwrap()
    };
    assert_eq!(first_day(projection), first_day(&before[3]) + 6_400);
    let imagined = world.what_if(&json!({})).await;
    assert_eq!(line(&imagined, "Hobbies")["covered"], usd(-6_400));

    assert_eq!(world.take_back(&made).await, StatusCode::NO_CONTENT);
    assert_eq!(world.take_back(&made).await, StatusCode::NOT_FOUND);
    assert!(world.answers().await == before, "every answer is back");
    assert!(world.covers("").await.is_empty(), "none is listed");
}

#[tokio::test]
async fn a_goal_that_covers_has_less_set_aside_wherever_it_is_shown() {
    let world = world().await;
    let plan = world.overspent().await;
    let before = world.answers().await;

    let made = world
        .cover(&confirmed(cover(&from(&plan.trip), &plan.cafes, 6_400)))
        .await;

    let trip = format!("{ITEMS}/{}", plan.trip.as_str().unwrap());
    let same = world
        .admin_send(Method::PATCH, &trip, &json!({"name": "Trip"}))
        .await;
    let one = world.read(&trip).await;
    let listed = world.read(ITEMS).await;
    let buckets = world.read("/api/v1/buckets").await;
    for (place, goal) in [
        ("one", &one["goal"]),
        ("a list", &named(&listed, "items", "Trip")["goal"]),
        ("a change of nothing", &same["goal"]),
        ("the buckets", named(&buckets, "goals", "Trip")),
    ] {
        assert_eq!(goal["set_aside"], usd(17_200), "{place}");
        assert_eq!(goal["drawn"], usd(6_400), "{place}");
        assert_eq!(goal["short"], usd(6_400), "{place}");
    }
    let renamed = world
        .admin_send(Method::PATCH, &trip, &json!({"name": "Holiday"}))
        .await;
    assert_eq!(renamed["goal"], one["goal"], "a change");
    world
        .admin_send(Method::PATCH, &trip, &json!({"name": "Trip"}))
        .await;
    assert_eq!(world.free().await, 712_800);

    assert_eq!(world.take_back(&made).await, StatusCode::NO_CONTENT);
    let after = world.answers().await;
    assert!(after[..4] == before[..4], "every number is back");
}

#[tokio::test]
async fn the_emergency_fund_covers_without_freeing_money() {
    let world = world().await;
    let plan = world.overspent().await;

    let from_fund = confirmed(cover(&fund(), &plan.restaurants, 6_400));
    let (status, problem) = world.try_cover(&from_fund).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "no fund is set");
    assert_eq!(
        problem["detail"],
        "no emergency fund is set in this currency, so it can't cover anything"
    );

    world.emergency_fund(10_000).await;
    world.cover(&from_fund).await;

    let buckets = world.read("/api/v1/buckets").await;
    let restaurants = named(&buckets, "buckets", "Restaurants");
    assert_eq!(restaurants["over"], usd(6_400));
    assert_eq!(restaurants["uncovered"], usd(0));
    assert_eq!(world.free().await, 696_400, "less the 100.00 of the fund");
    let again = confirmed(cover(&fund(), &plan.restaurants, 1));
    assert_eq!(
        world.try_cover(&again).await.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "nothing is left to cover"
    );
}

/// A course of 1,000.00 lent 400.00 to the upkeep budget of its category, 900.00 spent of 500.00.
/// Settled as paid, it takes all 900.00 off the budget's spending, what it lent included, as with
/// no cover.
#[tokio::test]
async fn plan_versus_actual_reads_what_a_settled_bill_lent() {
    let world = world().await;
    let checking = world.overspent().await.checking;
    let home = world.expense("Home").await;
    let course = json!({"type": "one_off", "on": "2026-11-05"});
    let course = outflow("Course", 100_000, home, &course);
    let course = world.item(&with(course, "tier", json!("flexible"))).await;
    let upkeep = outflow("Upkeep", 50_000, home, &monthly("2026-11-20"));
    let upkeep = world.item(&with(upkeep, "spending", json!("budget"))).await;
    for day in ["2026-11-06", "2026-11-07", "2026-11-08"] {
        world.spend(checking, day, 30_000, home).await;
    }
    let made = world.cover(&cover(&from(&course), &upkeep, 40_000)).await;
    let settlement = format!("{ITEMS}/{}/settlements/2026-11", course.as_str().unwrap());
    world
        .admin_send(Method::PUT, &settlement, &json!({"kind": "paid"}))
        .await;
    let spent = async || {
        let report = world
            .read("/api/v1/reports/plan-vs-actual?from=2026-11&months=1")
            .await;
        let rows = report["rollovers"].as_array().unwrap();
        let row = rows.iter().find(|row| row["category"] == json!(home));
        row.unwrap()["spent"].clone()
    };

    assert_eq!(spent().await, usd(0));
    world.take_back(&made).await;
    assert_eq!(spent().await, usd(0));
}

#[tokio::test]
async fn a_source_paused_after_it_lent_is_said_to_fall_short() {
    let world = world().await;
    let plan = world.overspent().await;
    let made = world
        .cover(&cover(&from(&plan.hobbies), &plan.restaurants, 6_400))
        .await;

    let hobbies = format!("{ITEMS}/{}", plan.hobbies.as_str().unwrap());
    world
        .admin_send(Method::PATCH, &hobbies, &json!({"active": false}))
        .await;

    for path in &ANSWERS[..4] {
        let answer = world.read(path).await;
        assert_eq!(answer["status"], "provisional", "{path}");
        let caution = super::caution(&answer, "cover_falls_short");
        assert_eq!(caution["cover"], made["id"], "{path}");
        assert_eq!(caution["missing"], usd(6_400), "{path}");
    }
    // Without hobbies' 100.00 and without the cover.
    assert_eq!(world.free().await, 716_400);
}

#[tokio::test]
async fn what_a_cover_may_not_do_is_refused() {
    let world = world().await;
    let plan = world.overspent().await;
    world.emergency_fund(10_000).await;
    let hobbies = from(&plan.hobbies);
    let euros = with(
        cover(&hobbies, &plan.restaurants, 1),
        "amount",
        json!({"minor_units": 1, "currency": "EUR"}),
    );
    let unsaid = cover(&fund(), &plan.restaurants, 1);
    let not_allowed = "this source can't cover this bucket";
    let unconfirmed = "a cover from a goal or the emergency fund needs a person's confirmation";
    let too_large = "a cover can't be more than the source has or the bucket is over";
    for (case, body, detail) in [
        (
            "must pay lends",
            confirmed(cover(&from(&plan.rent), &plan.restaurants, 1)),
            "must pay money never covers anything else",
        ),
        (
            "essentials to flexible",
            cover(&from(&plan.groceries), &plan.restaurants, 1),
            not_allowed,
        ),
        (
            "flexible to must pay",
            cover(&hobbies, &plan.rent, 1),
            not_allowed,
        ),
        (
            "a goal, unconfirmed",
            cover(&from(&plan.trip), &plan.restaurants, 1),
            unconfirmed,
        ),
        (
            "the fund, unconfirmed",
            with(unsaid, "confirmed", json!(false)),
            unconfirmed,
        ),
        (
            "past the overspend",
            cover(&hobbies, &plan.restaurants, 6_401),
            too_large,
        ),
        (
            "to a bucket that isn't over",
            confirmed(cover(&from(&plan.trip), &plan.groceries, 1)),
            too_large,
        ),
        (
            "nothing",
            cover(&hobbies, &plan.restaurants, 0),
            "amount must be between 1 and 1000000000000000 minor units",
        ),
        (
            "another currency",
            euros,
            "a cover's source, bucket and amount must be in one currency",
        ),
        (
            "itself",
            cover(&from(&plan.restaurants), &plan.restaurants, 1),
            "a bucket can't cover itself",
        ),
        (
            "to a goal",
            cover(&hobbies, &plan.trip, 1),
            "only a bill, a budget or a one-off of this month can be covered",
        ),
    ] {
        let (status, problem) = world.try_cover(&body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{case}");
        assert_eq!(problem["detail"], detail, "{case}");
    }
    let missing = json!(PlannedItemId::new());
    for (case, body) in [
        (
            "a missing source",
            cover(&from(&missing), &plan.restaurants, 1),
        ),
        ("a missing bucket", cover(&hobbies, &missing, 1)),
        ("the fund to a missing one", cover(&fund(), &missing, 1)),
    ] {
        let (status, problem) = world.try_cover(&body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{case}");
        assert_eq!(problem["code"], "not_found", "{case}");
    }
    assert!(world.covers("").await.is_empty(), "nothing was stored");
    assert!(world.audited("cover").await.is_empty(), "nor audited");
}

/// Hobbies has 100.00: enough for either overspend of 64.00 and not for both.
#[tokio::test]
async fn two_covers_cant_take_the_same_dollars() {
    let world = world().await;
    let plan = world.overspent().await;
    let one = cover(&from(&plan.hobbies), &plan.restaurants, 6_400);
    let other = cover(&from(&plan.hobbies), &plan.cafes, 6_400);

    let (one, other) = tokio::join!(world.try_cover(&one), world.try_cover(&other));

    let mut statuses = [one.0, other.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::CREATED, StatusCode::UNPROCESSABLE_ENTITY]
    );
    assert_eq!(world.free().await, 712_800);
}

#[tokio::test]
async fn a_retry_with_the_same_key_makes_one_cover() {
    let world = world().await;
    let plan = world.overspent().await;
    let body = cover(&from(&plan.hobbies), &plan.restaurants, 3_000);
    let send = || world.send_keyed(Method::POST, COVERS, &world.admin, Some(&body), Some("one"));

    let first = send().await;
    let again = send().await;

    assert_eq!(first.0, StatusCode::CREATED);
    assert!(again == first, "the first answer again");
    assert_eq!(world.covers("").await.len(), 1);
}

#[tokio::test]
async fn a_finished_months_cover_stays_and_so_do_its_items() {
    let world = world().await;
    let plan = world.overspent().await;
    let made = world
        .cover(&cover(&from(&plan.hobbies), &plan.restaurants, 6_400))
        .await;
    world.server.clock.set(noon("2026-12-10"));
    world.balance(plan.checking, "2026-12-09", 1_000_000).await;
    let november = world.read("/api/v1/buckets?month=2026-11").await;
    let restaurants = named(&november, "buckets", "Restaurants");
    assert_eq!(restaurants["covered_in"], usd(6_400));

    assert_eq!(world.take_back(&made).await, StatusCode::CONFLICT);
    for item in [&plan.hobbies, &plan.restaurants] {
        assert_eq!(world.delete_item(item).await, StatusCode::CONFLICT);
    }

    assert!(world.covers("").await.is_empty(), "none this month");
    assert_eq!(world.covers("?month=2026-11").await, [made]);
    let still = world.read("/api/v1/buckets?month=2026-11").await;
    assert!(still == november, "the finished month is as it was");
    let uncovered = world.delete_item(&plan.cafes).await;
    assert_eq!(uncovered, StatusCode::NO_CONTENT, "no cover names it");
}

#[tokio::test]
async fn deleting_an_item_takes_this_months_covers_with_it_and_says_so() {
    let world = world().await;
    let plan = world.overspent().await;
    world
        .cover(&cover(&from(&plan.hobbies), &plan.restaurants, 6_400))
        .await;
    world
        .cover(&confirmed(cover(&from(&plan.trip), &plan.cafes, 100)))
        .await;

    let deleted = world.delete_item(&plan.hobbies).await;

    assert_eq!(deleted, StatusCode::NO_CONTENT);
    let left = world.covers("").await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["to"], plan.cafes);
    let audited = world.audited("planned_item").await;
    assert_eq!(audited[0].0, "planned_item.delete");
    let (AuditValue::Text(covers), _) = change(&audited[0].1, "covers") else {
        panic!("the covers are recorded as text");
    };
    assert!(covers.contains("6400"), "how much it gave");
}

#[tokio::test]
async fn each_cover_and_its_removal_are_audited() {
    let world = world().await;
    let plan = world.overspent().await;
    let made = world
        .cover(&cover(&from(&plan.hobbies), &plan.restaurants, 6_400))
        .await;
    world.take_back(&made).await;

    let audited = world.audited("cover").await;
    let actions: Vec<&str> = audited.iter().map(|(action, _)| action.as_str()).collect();
    assert_eq!(actions, ["cover.delete", "cover.create"]);
    let text = |value: &Value| AuditValue::Text(value.as_str().unwrap().to_owned());
    for (field, value) in [
        ("month", text(&json!("2026-11"))),
        ("on", text(&json!("2026-11-10"))),
        ("source", text(&json!("bucket"))),
        ("from", text(&plan.hobbies)),
        ("to", text(&plan.restaurants)),
        ("amount_minor", AuditValue::Int(6_400)),
        ("currency", text(&json!("USD"))),
    ] {
        assert_eq!(change(&audited[0].1, field).0, value, "{field} taken back");
        assert_eq!(change(&audited[1].1, field).1, value, "{field} made");
    }
    assert_eq!(made["member"], json!(world.alice.member));
    assert!(made["agent"].is_string(), "the token it came through");
}

/// Half past one on 1 December in Auckland is still 30 November in UTC.
#[tokio::test]
async fn a_cover_falls_on_the_households_day_and_a_new_zone_doesnt_move_it() {
    let world = world().await;
    let plan = world.overspent().await;
    let items = world.read(ITEMS).await;
    let eating = named(&items, "items", "Restaurants")["category"].clone();
    let eating = serde_json::from_value(eating).unwrap();
    let zone = json!({"timezone": "Pacific/Auckland"});
    world.admin_send(Method::PATCH, SETTINGS, &zone).await;
    world
        .server
        .clock
        .set("2026-11-30T12:30:00Z".parse().unwrap());
    world
        .spend(plan.checking, "2026-12-01", 36_400, eating)
        .await;
    world.balance(plan.checking, "2026-12-01", 1_000_000).await;

    let from_trip = cover(&from(&plan.trip), &plan.restaurants, 6_400);
    let made = world.cover(&confirmed(from_trip)).await;

    assert_eq!(made["month"], "2026-12");
    assert_eq!(made["on"], "2026-12-01");
    world.settings(&json!({"timezone": "UTC"})).await;
    assert_eq!(world.covers("?month=2026-12").await, [made]);
}

/// Reading needs the forecast's access and making one the plan's, and the refusal is the same
/// whatever exists.
#[tokio::test]
async fn a_reader_lists_and_cant_cover_and_a_partial_token_does_neither() {
    let world = world().await;
    let plan = world.overspent().await;
    let body = cover(&from(&plan.hobbies), &plan.restaurants, 100);
    let made = world.cover(&body).await;
    let one = format!("{COVERS}/{}", made["id"].as_str().unwrap());
    let missing = format!("{COVERS}/{}", CoverId::new());
    let reader = world.token(Scope::Read, vec![all(Transactions)]).await;
    let partial = world
        .token(Scope::Write, vec![on(plan.checking, Write), all(Balances)])
        .await;

    for (case, token, lists) in [
        ("a reader", &reader, StatusCode::OK),
        ("a partial token", &partial, StatusCode::FORBIDDEN),
    ] {
        let listed = world.send(Method::GET, COVERS, token, None).await;
        assert_eq!(listed.0, lists, "{case}");
        let refused = world.send(Method::POST, COVERS, token, Some(&body)).await;
        assert_eq!(refused.0, StatusCode::FORBIDDEN, "{case}");
        let there = world.send(Method::DELETE, &one, token, None).await;
        let not_there = world.send(Method::DELETE, &missing, token, None).await;
        assert_eq!(there.0, StatusCode::FORBIDDEN, "{case}");
        assert!(there == not_there, "{case}: whether it exists isn't told");
    }
    assert_eq!(world.covers("").await.len(), 1);
}

#[tokio::test]
async fn an_agent_covers_lists_and_takes_back_over_mcp() {
    let world = world().await;
    let plan = world.overspent().await;
    let token = world.token(Scope::Write, vec![all(Write)]).await;
    let server = &world.server;
    let call =
        async |name: &str, arguments: Value| match tool(server, &token, name, arguments).await {
            Answer::Value(value) => value,
            Answer::Problem(problem) => panic!("{name}: {}", problem["code"]),
        };
    let mut arguments = cover(&from(&plan.hobbies), &plan.restaurants, 6_400);
    arguments["idempotency_key"] = json!("one");

    let made = call("create_cover", arguments.clone()).await;
    let again = call("create_cover", arguments).await;

    assert!(made == again, "a retry answers as the first call did");
    let listed = call("list_covers", json!({})).await;
    assert_eq!(listed["items"], json!([made.clone()]));
    assert!(!made["agent"].is_null(), "the token is recorded");
    assert_eq!(world.free().await, 712_800);

    call("remove_cover", json!({"cover_id": made["id"]})).await;

    assert_eq!(world.free().await, 706_400);
    assert!(world.covers("").await.is_empty(), "none is listed");
}

/// Every forecast reads every cover, so a month is limited. The covers that fill it are written
/// to the store directly: 200 requests would only check each one against the buckets again.
#[tokio::test]
async fn a_month_holds_at_most_200_covers() {
    let world = world().await;
    let plan = world.overspent().await;
    let one = cover(&from(&plan.hobbies), &plan.restaurants, 1);
    let made = world.cover(&one).await;
    let month = serde_json::from_value(made["month"].clone()).unwrap();
    let store = &world.server.store;
    let record = store.covers_in(month).await.unwrap().remove(0);
    let mut tx = store.begin().await.unwrap();
    for _ in 0..198 {
        let copy = CoverRecord {
            id: CoverId::new(),
            ..record.clone()
        };
        tx.insert_cover(&copy).await.unwrap();
    }
    tx.commit().await.unwrap();

    world.cover(&one).await;
    let (status, problem) = world.try_cover(&one).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["detail"], "a month holds at most 200 covers");
    assert_eq!(world.covers("").await.len(), 200);
}
