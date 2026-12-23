//! What needs a look in the whole household: every source an overspend is offered is one a cover
//! accepts, for the amount it says.

use axum::http::Method;
use serde_json::{Value, json};

use super::expected::minor;
use super::world::{World, id_of};

const LIST: &str = "/needs-a-look";

/// Far past the household's cash, so that free money absorbs no overspend.
const FUND: i64 = 1_000_000_000;

/// What `list` says `item` is over by: 0 once it isn't listed.
fn over(list: &Value, item: &Value) -> i64 {
    let entries = list["entries"].as_array().unwrap();
    let mut of_item = entries.iter().filter(|entry| entry["item"] == *item);
    let entry = of_item.find(|entry| !entry["over"].is_null());
    entry.map_or(0, |entry| minor(&entry["over"]))
}

/// Coffee is always over. Fuel is once it plans 1.00, and is essentials, where Coffee is flexible.
/// It changes the plan, so nothing reads the household's numbers after it.
pub(super) async fn every_source_offered_is_accepted(world: &World<'_>) {
    let plan = world.get("/plan-items").await;
    let items = plan["items"].as_array().unwrap();
    let fuel = items.iter().find(|item| item["name"] == "Fuel").unwrap();
    let amount = json!({"amount": {"minor_units": 100, "currency": "USD"}});
    let uri = format!("/plan-items/{}", id_of(fuel));
    world.send(Method::PATCH, &uri, &amount).await;
    let fund = json!({"kind": "fixed", "minor_units": FUND});
    let uri = "/household/emergency-funds/USD";
    world.send(Method::PUT, uri, &fund).await;

    let before = world.get(LIST).await;
    let entries = before["entries"].as_array().unwrap();
    let mut asking = Vec::new();
    let (mut buckets, mut goals, mut funds) = (0, 0, 0);
    for entry in entries {
        if entry["kind"] != "needs_a_source" {
            continue;
        }
        let name = entry["name"].as_str().unwrap();
        asking.push(name);
        for source in entry["sources"].as_array().unwrap() {
            let is_goal = !source["goal_catches_up_by"].is_null();
            let case = if source["from"]["kind"] == "emergency_fund" {
                funds += 1;
                "the emergency fund"
            } else if is_goal {
                goals += 1;
                "a goal"
            } else {
                buckets += 1;
                "a bucket"
            };
            let body = json!({
                "from": source["from"],
                "to": entry["item"],
                "amount": source["takes"],
                "confirmed": source["needs_confirmation"],
            });
            // It must be accepted.
            let made = world.send(Method::POST, "/covers", &body).await;
            let after = world.get(LIST).await;
            let left = minor(&entry["over"]) - minor(&source["takes"]);
            assert!(
                over(&after, &entry["item"]) == left,
                "{name} from {case}: over by what the cover left"
            );
            let uri = format!("/covers/{}", id_of(&made));
            world.send(Method::DELETE, &uri, &Value::Null).await;
            let restored = world.get(LIST).await;
            assert!(restored == before, "{name} from {case}: taken back");
        }
    }
    assert_eq!(asking, ["Fuel", "Coffee"], "essentials first");
    assert!(buckets >= 2, "a bucket is offered to each");
    assert_eq!((goals, funds), (2, 2), "so are the goal and the fund");
}
