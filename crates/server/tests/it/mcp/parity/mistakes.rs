//! What a client that got a call wrong is told: which argument, what it takes, and never
//! what it sent.

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};

use super::super::{Answer, tool};
use super::{Household, SENT, api, household};

const AN_ID: &str = "it must be an id (a UUID) coffer gave";

/// A call that is wrong in one way, most often holding [`SENT`], with what the answer must say.
type Mistake = (&'static str, Value, String);

fn mistakes_reading() -> Vec<Mistake> {
    let says = str::to_owned;
    vec![
        (
            "get_spending",
            json!({}),
            says("the `from` argument is missing: it must be a date written YYYY-MM-DD"),
        ),
        (
            "get_spending",
            json!({"from": "2026-10-01", "to": "2026-10-31", "limit": SENT}),
            says("the `limit` argument is not valid: it must be a whole number from 1 to 200"),
        ),
        (
            "get_account",
            json!({"id": SENT}),
            format!("the `account_id` argument is missing: {AN_ID}"),
        ),
        (
            "get_buckets",
            json!({"month": SENT}),
            says(
                "the `month` argument is not valid: it must be a month written YYYY-MM, such as \
                 2026-10",
            ),
        ),
        (
            "list_covers",
            json!({SENT: 1}),
            says("an argument is not recognised: this tool takes `month`"),
        ),
        (
            "whoami",
            json!({SENT: 1}),
            says("an argument is not recognised: this tool takes none"),
        ),
        (
            "list_review_queue",
            json!({"review": SENT}),
            says("the `review` argument is not taken here: this tool always uses `unreviewed`"),
        ),
    ]
}

fn mistakes_reviewing(household: &Household) -> Vec<Mistake> {
    let Household {
        transaction,
        category,
        ..
    } = household;
    let review = |operation: Value| json!({"operations": [{"id": transaction}, operation]});
    let says = str::to_owned;
    let review_names = "`assignee`, `expected_revision`, `id`, `review`, `splits`";
    vec![
        (
            "review_transactions",
            json!({}),
            says("the `operations` argument is missing: it must be a list"),
        ),
        // The API's shape, which the guide once showed for the tool.
        (
            "review_transactions",
            review(json!({"id": transaction, "patch": {"notes": SENT}})),
            format!(
                "operations[1]: a field of `operations[1]` is not recognised: it takes \
                 {review_names}"
            ),
        ),
        (
            "review_transactions",
            review(json!({"id": transaction, "review": SENT})),
            says(
                "operations[1]: `operations[1].review` is not valid: it must be one of \
                 `unreviewed`, `reviewed`, or `null`",
            ),
        ),
        (
            "review_transactions",
            review(json!({"id": SENT})),
            format!("operations[1]: `operations[1].id` is not valid: {AN_ID}"),
        ),
        // A split as it is read, which isn't how it is written.
        (
            "review_transactions",
            review(json!({"id": transaction, "splits": [
                {"category": category, "minor_units": -1234},
                {"category": category, "amount": {"minor_units": -1, "currency": SENT}}]})),
            says(
                "operations[1]: a field of `operations[1].splits[1]` is not recognised: it takes \
                 `category`, `goal`, `minor_units`",
            ),
        ),
        (
            "review_transactions",
            review(json!({"id": transaction, "splits": [
                {"category": category, "minor_units": -1234}, {"category": category}]})),
            says(
                "operations[1]: `operations[1].splits[1].minor_units` is missing: it must be a \
                 whole number",
            ),
        ),
        (
            "review_transactions",
            review(json!({"id": transaction, "splits": [
                {"category": category, "minor_units": -12.34}]})),
            says(
                "operations[1]: `operations[1].splits[0].minor_units` is not valid: it must be a \
                 whole number",
            ),
        ),
    ]
}

fn mistakes_planning(household: &Household) -> Vec<Mistake> {
    let Household {
        category,
        item,
        group,
        ..
    } = household;
    let says = str::to_owned;
    vec![
        (
            "update_plan_item",
            json!({"item_id": item, "amount": 1200}),
            says(
                "the `amount` argument is not valid: it must be an object with `minor_units`, \
                 `currency`, or `null`",
            ),
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "schedule": {"every": 1}}),
            says("`schedule.type` is missing: it must be one of `recurring`, `one_off`, `goal`"),
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "schedule": {"type": "one_off", "on": SENT}}),
            says("`schedule.on` is not valid: it must be a date written YYYY-MM-DD"),
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "schedule": {"type": "one_off", "on": "2026-12-01", SENT: 1}}),
            says("a field of `schedule` is not recognised: it takes `on`, `type`"),
        ),
        (
            "create_category_group",
            json!({"name": "Fun", SENT: 1}),
            says(
                "an argument is not recognised: this tool takes `idempotency_key`, `name`, \
                 `position`",
            ),
        ),
        (
            "update_category",
            json!({"category_id": category, "group": group, "position": -1}),
            says(
                "the `position` argument is not valid: it must be a whole number from 0 to \
                 10000, or `null`",
            ),
        ),
        (
            "set_emergency_fund",
            json!({"currency": SENT, "target": {"kind": "fixed", "minor_units": 1}}),
            says(
                "the `currency` argument is not valid: it must be an ISO 4217 currency code in \
                 capitals, such as USD",
            ),
        ),
        (
            "set_emergency_fund",
            json!({"currency": "USD", "target": {"kind": SENT}}),
            says("`target.kind` is not valid: it must be one of `fixed`, `months_of_outflows`"),
        ),
    ]
}

#[tokio::test]
async fn a_wrong_call_is_told_which_argument_and_what_it_takes() {
    let household = household().await;
    let mistakes = mistakes_reading()
        .into_iter()
        .chain(mistakes_reviewing(&household))
        .chain(mistakes_planning(&household));
    for (name, arguments, expected) in mistakes {
        let answer = tool(&household.server, &household.admin, name, arguments).await;
        let Answer::Problem(problem) = answer else {
            panic!("{name} must refuse: {expected}");
        };
        assert_eq!(problem["code"], "invalid", "{name}: {expected}");
        assert_eq!(problem["detail"], expected, "{name}");
    }
}

#[tokio::test]
async fn the_api_names_the_field_a_body_got_wrong() {
    let household = household().await;
    let Household {
        server,
        admin,
        transaction,
        category,
        ..
    } = &household;
    let split = json!({"category": category, "amount": {"minor_units": -1234}});
    let operation = json!({"id": transaction, "patch": {"splits": [split]}});
    let cases = [
        (
            "/api/v1/transactions/batch",
            json!({"operations": [operation]}),
            "operations[0]: a field of `operations[0].patch.splits[0]` is not recognised: it \
             takes `category`, `goal`, `minor_units`",
        ),
        (
            "/api/v1/category-groups",
            json!({SENT: "Fun"}),
            "a field is not recognised: this operation takes `name`, `position`",
        ),
        (
            "/api/v1/category-groups",
            json!({"position": 1}),
            "`name` is missing: it must be text: 1 to 100 characters, without control characters.",
        ),
    ];
    for (uri, body, expected) in cases {
        let (status, problem) = api(server, admin, Method::POST, uri, Some(&body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{expected}");
        assert_eq!(problem["detail"], expected, "{uri}");
    }
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `value` with [`SENT`] in place of each value in it, one at a time, and as a further name
/// in each object.
fn spoiled(value: &Value) -> Vec<Value> {
    let mut all = Vec::new();
    match value {
        Value::Object(members) => {
            for (name, member) in members {
                for one in spoiled(member) {
                    let mut copy = members.clone();
                    copy.insert(name.clone(), one);
                    all.push(Value::Object(copy));
                }
            }
            let mut copy = members.clone();
            copy.insert(SENT.to_owned(), json!(1));
            all.push(Value::Object(copy));
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                for one in spoiled(item) {
                    let mut copy = items.clone();
                    copy[index] = one;
                    all.push(Value::Array(copy));
                }
            }
        }
        _ => {}
    }
    all.push(json!(SENT));
    all.push(json!({SENT: SENT}));
    all.push(json!([SENT]));
    all
}

/// Wherever a value or a name of the caller's stands, no refusal and no log line has it.
/// Text a field takes as it is, such as a name, isn't refused and so isn't looked at.
#[tokio::test]
async fn nothing_sent_comes_back_in_a_refusal_or_a_log() {
    let household = household().await;
    let Household {
        transaction,
        category,
        member,
        item,
        ..
    } = &household;
    let calls = [
        (
            "review_transactions",
            json!({"operations": [{"id": transaction, "review": "reviewed", "assignee": member,
                   "expected_revision": "x", "splits": [{"category": category, "goal": item,
                   "minor_units": -1234}]}]}),
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "amount": {"minor_units": 1, "currency": "USD"},
                   "tier": "flexible", "effective_from": "next_month",
                   "schedule": {"type": "recurring", "every": 1, "unit": "months",
                                "anchor_on": "2026-01-05", "end_on": null}}),
        ),
        (
            "create_cover",
            json!({"from": {"kind": "bucket", "item": item}, "to": item, "confirmed": false,
                   "amount": {"minor_units": 1, "currency": "USD"}}),
        ),
        (
            "set_emergency_fund",
            json!({"currency": "USD", "target": {"kind": "months_of_outflows", "months": 3}}),
        ),
        (
            "list_transactions",
            json!({"account": "x", "from": "2026-10-01", "review": "reviewed", "limit": 5,
                   "assignee": "none", "flag": "source_removed", "pending": true}),
        ),
    ];
    let log = Captured::default();
    let writer = log.clone();
    // `serve` keeps the MCP library out of every log, since it logs whole messages.
    let targets = Targets::new()
        .with_default(tracing::Level::TRACE)
        .with_target("rmcp", LevelFilter::OFF);
    let lines = tracing_subscriber::fmt::layer()
        .with_writer(move || writer.clone())
        .with_ansi(false);
    let subscriber = tracing_subscriber::registry().with(lines.with_filter(targets));
    // A tool runs on a task of its own, on this thread as the whole test does.
    let caught = tracing::subscriber::set_default(subscriber);
    let mut refused = 0;
    for (name, arguments) in calls {
        for spoiled in spoiled(&arguments).into_iter().filter(Value::is_object) {
            let answer = tool(&household.server, &household.admin, name, spoiled).await;
            if let Answer::Problem(problem) = answer {
                assert!(!problem.to_string().contains(SENT), "{name}");
                refused += 1;
            }
        }
    }
    drop(caught);

    assert!(refused > 100, "the calls must be refused");
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("request body rejected"), "the log is caught");
    assert!(!text.contains(SENT), "the log must not hold what was sent");
}
