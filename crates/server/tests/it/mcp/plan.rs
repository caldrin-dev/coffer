//! The plan tools: what a create's key does, what a change keeps, clears or sets, and what
//! settling a month leaves alone.

use axum::http::{Method, StatusCode};
use coffer_domain::policy::WriteArea;
use coffer_server::secrets::SecretToken;
use serde_json::{Value, json};

use super::writer::{Writers, problem, value, writers};
use super::{Answer, rpc, tool};

/// A month near the test clock's today.
const MONTH: &str = "2026-10";

struct Plan {
    writers: Writers,
    token: SecretToken,
    category: Value,
    account: Value,
}

async fn plan() -> Plan {
    let writers = writers().await;
    let server = &writers.server;
    let categories = writers.writer_of(WriteArea::Categories).await;
    let group = json!({"name": "Home"});
    let group = value(tool(server, &categories, "create_category_group", group).await);
    let category = json!({"group": group["id"], "name": "Bills", "kind": "expense"});
    let category = value(tool(server, &categories, "create_category", category).await);
    let account = writers.account("Checking").await;
    let token = writers.writer_of(WriteArea::Plan).await;
    Plan {
        token,
        category: category["id"].clone(),
        account,
        writers,
    }
}

impl Plan {
    fn rent(&self) -> Value {
        json!({"name": "Rent", "category": self.category,
               "amount": {"minor_units": 100_000, "currency": "USD"},
               "direction": "outflow",
               "schedule": {"type": "recurring", "every": 1, "unit": "months",
                            "anchor_on": "2026-01-05"}})
    }

    async fn call(&self, name: &str, arguments: Value) -> Answer {
        tool(&self.writers.server, &self.token, name, arguments).await
    }

    async fn items(&self) -> Vec<Value> {
        let list = value(self.call("list_plan_items", json!({})).await);
        list["items"].as_array().unwrap().clone()
    }

    async fn item(&self, id: &Value) -> Value {
        value(self.call("get_plan_item", json!({"item_id": id})).await)
    }

    /// Sends `field` as `sent`, or leaves it out, and reads the item back.
    async fn change(&self, id: &Value, field: &str, sent: Option<Value>) -> Value {
        let mut arguments = json!({"item_id": id, "active": true});
        if let Some(sent) = sent {
            arguments[field] = sent;
        }
        value(self.call("update_plan_item", arguments).await);
        self.item(id).await
    }
}

#[tokio::test]
async fn a_create_with_a_key_is_made_once() {
    let plan = plan().await;
    let mut keyed = plan.rent();
    keyed["idempotency_key"] = json!("rent");
    let first = value(plan.call("create_plan_item", keyed.clone()).await);
    let again = value(plan.call("create_plan_item", keyed.clone()).await);
    assert!(first == again, "a retry answers as the first call did");
    assert_eq!(plan.items().await.len(), 1);

    keyed["name"] = json!("Water");
    let other = problem(plan.call("create_plan_item", keyed).await);
    assert_eq!(other["code"], "idempotency_key_reuse");

    value(plan.call("create_plan_item", plan.rent()).await);
    assert_eq!(plan.items().await.len(), 2);
}

/// The tool stands for exactly its operation's path: the API's key and body replay through
/// it, and the same key on another create tool answers nothing of this one's.
#[tokio::test]
async fn a_key_belongs_to_the_create_it_was_first_sent_to() {
    let plan = plan().await;
    let areas = [WriteArea::Plan, WriteArea::Categories];
    let token = plan.writers.writer_with(areas).await;
    let server = &plan.writers.server;
    let posted = plan
        .writers
        .post_keyed(&token, "/api/v1/plan-items", "one-key", &plan.rent())
        .await;
    let mut arguments = plan.rent();
    arguments["idempotency_key"] = json!("one-key");
    let replayed = tool(server, &token, "create_plan_item", arguments).await;
    assert!(value(replayed) == value(posted), "the tool replays the API");
    assert_eq!(plan.items().await.len(), 1);

    let group = json!({"name": "Fun", "idempotency_key": "one-key"});
    let other = tool(server, &token, "create_category_group", group).await;
    assert_eq!(problem(other)["code"], "idempotency_key_reuse");
}

#[tokio::test]
async fn an_account_hint_left_out_is_kept_null_is_cleared_and_a_value_is_set() {
    let plan = plan().await;
    let id = value(plan.call("create_plan_item", plan.rent()).await)["id"].clone();
    let account = Some(plan.account.clone());

    let set = plan.change(&id, "account_hint", account).await;
    assert!(set["account_hint"] == plan.account, "a value sets the hint");
    let kept = plan.change(&id, "account_hint", None).await;
    assert!(kept["account_hint"] == plan.account, "left out, it is kept");
    let cleared = plan.change(&id, "account_hint", Some(Value::Null)).await;
    assert!(cleared["account_hint"].is_null(), "null clears the hint");
}

#[tokio::test]
async fn notes_left_out_are_kept_null_clears_them_and_a_value_sets_them() {
    let plan = plan().await;
    let id = value(plan.call("create_plan_item", plan.rent()).await)["id"].clone();

    let set = plan.change(&id, "notes", Some(json!("on the fifth"))).await;
    assert_eq!(set["notes"], "on the fifth");
    let kept = plan.change(&id, "notes", None).await;
    assert_eq!(kept["notes"], "on the fifth");
    let cleared = plan.change(&id, "notes", Some(Value::Null)).await;
    assert_eq!(cleared["notes"], Value::Null);
}

#[tokio::test]
async fn a_month_is_settled_and_unsettled_and_the_item_stays() {
    let plan = plan().await;
    let id = value(plan.call("create_plan_item", plan.rent()).await)["id"].clone();
    let month = json!({"item_id": id, "month": MONTH});

    let mut paid = month.clone();
    paid["kind"] = json!("paid");
    let settled = value(plan.call("settle_plan_item", paid).await);
    assert_eq!(settled["kind"], "paid");
    assert_eq!(plan.item(&id).await["settlements"][0]["month"], MONTH);

    let unsettled = value(plan.call("unsettle_plan_item", month).await);
    assert_eq!(unsettled, json!({}));
    assert_eq!(plan.item(&id).await["settlements"], json!([]));
    assert_eq!(plan.items().await.len(), 1);
}

#[tokio::test]
async fn the_plan_tools_say_when_a_change_counts_and_that_settling_moves_no_money() {
    let plan = plan().await;
    let answer = rpc(&plan.writers.server, &plan.token, "tools/list", json!({})).await;
    let tools = answer["result"]["tools"].as_array().unwrap();
    let says = |name: &str, words: &[&str]| {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        let description = tool["description"].as_str().unwrap();
        for word in words {
            assert!(description.contains(word), "{name}: {word}");
        }
    };
    says(
        "update_plan_item",
        &[
            "`effective_from`",
            "this month",
            "next",
            "Changing `schedule` removes the item's settlements of the months whose dates it \
             changes, from the household's current month on; changing `amount`, its currency included, removes those from next month \
             on, so a bill paid this month stays paid.",
            "schedule takes effect from `effective_from`: this month (the default) or next month, \
             and past months keep their plan and dates",
            "A goal already spent can't get a later start or due date: make a new goal for its \
             next round",
            "For the `goal_spent_by_start` caution: if the spending was for an earlier round, \
             make a new goal for this round and complete this one; if it belongs to this goal, \
             move its `start_on` to before the first purchase.",
        ],
    );
    says("settle_plan_item", &["one month", "moves no money"]);
    says(
        "create_plan_item",
        &["retry with the same `idempotency_key`"],
    );
}

#[tokio::test]
async fn a_spent_goal_moved_later_is_refused_with_what_to_do_instead() {
    let world = crate::forecast::world().await;
    let checking = world
        .account_with("Checking", "checking", "USD", json!({}))
        .await;
    world.balance(checking, "2026-11-01", 1_000_000).await;
    let travel = world.expense("Travel").await;
    let schedule = json!({"type": "goal", "start_on": "2026-01-01", "due_on": "2026-12-01"});
    let goal = crate::forecast::outflow("Trip", 120_000, travel, &schedule);
    let goal = world.item(&goal).await;
    world
        .spend_linked(checking, "2026-10-20", 120_000, travel, &goal)
        .await;

    let later = json!({"type": "goal", "start_on": "2026-12-01", "due_on": "2027-12-01"});
    let moved = json!({"item_id": goal, "schedule": later});
    let refusal = problem(tool(&world.server, &world.admin, "update_plan_item", moved).await);

    assert_eq!(refusal["code"], "conflict");
    let detail = refusal["detail"].as_str().unwrap();
    assert!(detail.contains("Make a new goal for the next round"));
}

/// What was spent on a goal by its start reads the same through a tool as through the API.
#[tokio::test]
async fn a_goal_spent_by_its_start_is_said_by_the_tools_as_by_the_api() {
    let world = crate::forecast::world().await;
    let checking = world
        .account_with("Checking", "checking", "USD", json!({}))
        .await;
    world.balance(checking, "2026-11-01", 1_000_000).await;
    let travel = world.expense("Travel").await;
    let schedule = json!({"type": "goal", "start_on": "2026-10-25", "due_on": "2027-12-01"});
    let goal = crate::forecast::outflow("Trip", 120_000, travel, &schedule);
    let goal = world.item(&goal).await;
    world
        .spend_linked(checking, "2026-10-20", 50_000, travel, &goal)
        .await;

    let early = json!({"minor_units": 50_000, "currency": "USD"});
    let item = format!("/api/v1/plan-items/{}", goal.as_str().unwrap());
    for start_on in ["2026-10-19", "2026-10-25"] {
        let schedule = json!({"type": "goal", "start_on": start_on, "due_on": "2027-12-01"});
        let moved = json!({"item_id": goal, "schedule": schedule});
        let changed = value(tool(&world.server, &world.admin, "update_plan_item", moved).await);
        let read = json!({"item_id": goal});
        let read = value(tool(&world.server, &world.admin, "get_plan_item", read).await);
        assert!(changed == read, "{start_on}: must answer as a read does");
    }

    for (name, arguments, uri) in [
        ("get_plan_item", json!({"item_id": goal}), item.as_str()),
        ("get_forecast", json!({}), "/api/v1/forecast"),
        ("get_free_money", json!({}), "/api/v1/free-money"),
        ("get_buckets", json!({}), "/api/v1/buckets"),
    ] {
        let answered = value(tool(&world.server, &world.admin, name, arguments).await);
        let (status, text) = world.send(Method::GET, uri, &world.admin, None).await;
        assert_eq!(status, StatusCode::OK, "{name}");
        let api: Value = serde_json::from_str(&text).unwrap();
        assert!(answered == api, "{name}: must answer as the API does");
        if name == "get_plan_item" {
            assert_eq!(answered["goal"]["spent_by_start"], early);
        } else {
            let said = crate::forecast::caution(&answered, "goal_spent_by_start");
            assert_eq!(said["amount"], early, "{name}");
        }
    }
}

/// A new amount from next month leaves this month's plan and its mark, and ends the later one.
#[tokio::test]
async fn a_change_from_next_month_keeps_this_months_amount_and_mark() {
    let plan = plan().await;
    let id = value(plan.call("create_plan_item", plan.rent()).await)["id"].clone();
    // The test clock's today is in January 2027.
    for month in ["2027-01", "2027-02"] {
        let paid = json!({"item_id": id, "month": month, "kind": "paid"});
        value(plan.call("settle_plan_item", paid).await);
    }
    let raised = json!({"item_id": id, "effective_from": "next_month",
                        "amount": {"minor_units": 120_000, "currency": "USD"}});

    value(plan.call("update_plan_item", raised).await);

    let item = plan.item(&id).await;
    assert_eq!(item["amount"]["minor_units"], 100_000);
    let settled: Vec<&Value> = item["settlements"].as_array().unwrap().iter().collect();
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0]["month"], "2027-01");
    assert_eq!(item["versions"].as_array().unwrap().len(), 2);
}
