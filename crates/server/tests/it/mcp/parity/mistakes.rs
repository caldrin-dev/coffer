//! What a client that got a call wrong is told: which argument, what it takes, and never
//! what it sent.

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};

use super::super::{Answer, tool};
use super::{Household, SENT, api, household};

/// What a refusal must hold, whatever words are around it: the field at fault, what is wrong
/// with it and what it takes.
type Told = [&'static str; 3];

/// A call that is wrong in one way, most often holding [`SENT`], with what it must be told.
type Mistake = (&'static str, Value, Told);

const MISSING: &str = "is missing";
const INVALID: &str = "is not valid";
const UNKNOWN: &str = "is not recognised";

#[track_caller]
fn assert_told(problem: &Value, told: Told, case: &str) {
    assert_eq!(problem["code"], "invalid", "{case}: {told:?}");
    let detail = problem["detail"].as_str().unwrap();
    for part in told {
        assert!(detail.contains(part), "{case} must be told {part}");
    }
}

fn mistakes_reading() -> Vec<Mistake> {
    vec![
        (
            "get_spending",
            json!({}),
            ["`from` argument", MISSING, "YYYY-MM-DD"],
        ),
        (
            "get_spending",
            json!({"from": "2026-10-01", "to": "2026-10-31", "limit": SENT}),
            ["`limit` argument", INVALID, "from 1 to 200"],
        ),
        // Whole and above zero, and still more than the type holds.
        (
            "list_transactions",
            json!({"limit": 4_294_967_296_u64}),
            ["`limit` argument", INVALID, "from 0 to 4294967295"],
        ),
        (
            "list_transactions",
            json!({"view": SENT}),
            ["`view` argument", INVALID, "`full`, `compact`"],
        ),
        (
            "list_review_queue",
            json!({"view": SENT}),
            ["`view` argument", INVALID, "`full`, `compact`"],
        ),
        (
            "review_transactions",
            json!({"operations": [], "view": SENT}),
            ["`view` argument", INVALID, "`full`, `compact`"],
        ),
        (
            "get_account",
            json!({"id": SENT}),
            ["`account_id` argument", MISSING, "a UUID"],
        ),
        (
            "get_buckets",
            json!({"month": SENT}),
            ["`month` argument", INVALID, "YYYY-MM"],
        ),
        (
            "list_covers",
            json!({SENT: 1}),
            ["an argument", UNKNOWN, "takes `month`"],
        ),
        (
            "whoami",
            json!({SENT: 1}),
            ["an argument", UNKNOWN, "takes none"],
        ),
        (
            "list_review_queue",
            json!({"review": SENT}),
            ["`review` argument", "not taken here", "`unreviewed`"],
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
    vec![
        (
            "review_transactions",
            json!({}),
            ["`operations` argument", MISSING, "a list"],
        ),
        // The API's shape, which the guide once showed for the tool.
        (
            "review_transactions",
            review(json!({"id": transaction, "patch": {"notes": SENT}})),
            [
                "a field of `operations[1]`",
                UNKNOWN,
                "takes `assignee`, `expected_revision`, `id`, `review`, `splits`",
            ],
        ),
        (
            "review_transactions",
            review(json!({"id": transaction, "review": SENT})),
            [
                "`operations[1].review`",
                INVALID,
                "`unreviewed`, `reviewed`, or `null`",
            ],
        ),
        (
            "review_transactions",
            review(json!({"id": SENT})),
            ["`operations[1].id`", INVALID, "a UUID"],
        ),
        // A split as it is read, which isn't how it is written.
        (
            "review_transactions",
            review(json!({"id": transaction, "splits": [
                {"category": category, "minor_units": -1234},
                {"category": category, "amount": {"minor_units": -1, "currency": SENT}}]})),
            [
                "a field of `operations[1].splits[1]`",
                UNKNOWN,
                "takes `category`, `goal`, `minor_units`",
            ],
        ),
        (
            "review_transactions",
            review(json!({"id": transaction, "splits": [
                {"category": category, "minor_units": -1234}, {"category": category}]})),
            [
                "`operations[1].splits[1].minor_units`",
                MISSING,
                "a whole number",
            ],
        ),
        (
            "review_transactions",
            review(json!({"id": transaction, "splits": [
                {"category": category, "minor_units": -12.34}]})),
            [
                "`operations[1].splits[0].minor_units`",
                INVALID,
                "a whole number",
            ],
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
    vec![
        (
            "update_plan_item",
            json!({"item_id": item, "amount": 1200}),
            [
                "`amount` argument",
                INVALID,
                "an object with `minor_units`, `currency`",
            ],
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "schedule": {"every": 1}}),
            ["`schedule.type`", MISSING, "`recurring`, `one_off`, `goal`"],
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "schedule": {"type": "one_off", "on": SENT}}),
            ["`schedule.on`", INVALID, "YYYY-MM-DD"],
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "schedule": {"type": "one_off", "on": "2026-12-01", SENT: 1}}),
            ["a field of `schedule`", UNKNOWN, "takes `on`, `type`"],
        ),
        (
            "update_plan_item",
            json!({"item_id": item, "effective_from": SENT,
                   "schedule": {"type": "recurring", "every": 1, "unit": "months",
                                "anchor_on": "2026-01-28"}}),
            ["`effective_from` argument", INVALID, "`next_month`"],
        ),
        (
            "create_category_group",
            json!({"name": "Fun", SENT: 1}),
            [
                "an argument",
                UNKNOWN,
                "takes `idempotency_key`, `name`, `position`",
            ],
        ),
        (
            "update_category",
            json!({"category_id": category, "group": group, "position": -1}),
            ["`position` argument", INVALID, "from 0 to 10000, or `null`"],
        ),
        (
            "set_emergency_fund",
            json!({"currency": SENT, "target": {"kind": "fixed", "minor_units": 1}}),
            ["`currency` argument", INVALID, "ISO 4217"],
        ),
        (
            "set_emergency_fund",
            json!({"currency": "USD", "target": {"kind": SENT}}),
            ["`target.kind`", INVALID, "`fixed`, `months_of_outflows`"],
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
    for (name, arguments, told) in mistakes {
        let answer = tool(&household.server, &household.admin, name, arguments).await;
        let Answer::Problem(problem) = answer else {
            panic!("{name} must refuse: {told:?}");
        };
        assert_told(&problem, told, name);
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
            [
                "a field of `operations[0].patch.splits[0]`",
                UNKNOWN,
                "takes `category`, `goal`, `minor_units`",
            ],
        ),
        (
            "/api/v1/category-groups",
            json!({SENT: "Fun"}),
            ["a field", UNKNOWN, "takes `name`, `position`"],
        ),
        (
            "/api/v1/category-groups",
            json!({"position": 1}),
            ["`name`", MISSING, "1 to 100 characters"],
        ),
    ];
    for (uri, body, told) in cases {
        let (status, problem) = api(server, admin, Method::POST, uri, Some(&body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{told:?}");
        assert_told(&problem, told, uri);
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
