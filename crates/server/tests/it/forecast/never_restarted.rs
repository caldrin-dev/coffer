//! Goals whose dates were never moved, with nothing spent on them by their start, answer the same
//! figures as before the rules on spent goals (spec §8.9 R8a). Each is worked by hand.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::{World, goal_schedule, monthly, noon, outflow, usd, with, world};

async fn read(world: &World, uri: &str) -> Value {
    let (status, text) = world.send(Method::GET, uri, &world.admin, None).await;
    assert_eq!(status, StatusCode::OK, "the read must succeed");
    serde_json::from_str(&text).unwrap()
}

/// Each of `fields` of `goal`, in the currency's minor units.
fn assert_amounts(case: &str, goal: &Value, fields: &[(&str, i64)]) {
    for &(field, minor_units) in fields {
        assert_eq!(goal[field], usd(minor_units), "{case}: {field}");
    }
}

/// Each goal's month in plan versus actual since the month `from`: the month, the goal, what it
/// accrued and what was spent against it, in order.
async fn reported(world: &World, from: &str) -> Vec<(String, String, i64, i64)> {
    let uri = format!("/api/v1/reports/plan-vs-actual?from={from}");
    let report = read(world, &uri).await;
    let mut rows: Vec<_> = report["goals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let amount = |field: &str| row[field]["minor_units"].as_i64().unwrap();
            (
                row["month"].as_str().unwrap().to_owned(),
                row["name"].as_str().unwrap().to_owned(),
                amount("accrued"),
                amount("spent_against"),
            )
        })
        .collect();
    rows.sort();
    rows
}

/// On 10 November 2026, with 10,000.00 in the bank:
///
/// - a trip of 3,650.00 over 2026's 365 days has accrued 313 days, 3,130.00, spent 1,000.00 of it
///   and lent 300.00 to a budget today, so it holds 1,830.00;
/// - a finished goal of 2,000.00 spent it all and holds nothing;
/// - a goal of 1,500.00, due on 30 September and not completed, spent 400.00 and holds 1,100.00.
///
/// 7,070.00 is free.
#[tokio::test]
async fn goals_never_started_again_answer_as_before() {
    let world = world().await;
    world.server.clock.set(noon("2026-11-10"));
    let checking = world
        .account_with("Checking", "checking", "USD", json!({}))
        .await;
    for day in ["2026-05-31", "2026-08-31", "2026-11-09"] {
        world.balance(checking, day, 1_000_000).await;
    }
    let travel = world.expense("Travel").await;
    let hobbies = world.expense("Hobbies").await;
    let mut done = goal_schedule("2026-01-01", "2026-06-30");
    done["completed"] = json!(true);
    let mut ids = Vec::new();
    for (name, target, schedule, spent_on, spent) in [
        (
            "Trip",
            365_000,
            goal_schedule("2026-01-01", "2027-01-01"),
            "2026-10-10",
            100_000,
        ),
        ("Done", 200_000, done, "2026-06-10", 200_000),
        (
            "Late",
            150_000,
            goal_schedule("2026-01-01", "2026-09-30"),
            "2026-09-10",
            40_000,
        ),
    ] {
        let id = world.item(&outflow(name, target, travel, &schedule)).await;
        world
            .spend_linked(checking, spent_on, spent, travel, &id)
            .await;
        ids.push(id);
    }
    let budget = with(
        outflow("Hobbies", 10_000, hobbies, &monthly("2026-11-01")),
        "spending",
        json!("budget"),
    );
    let budget = world.item(&budget).await;
    world.spend(checking, "2026-11-05", 40_000, hobbies).await;
    let cover = json!({
        "from": {"kind": "bucket", "item": ids[0]},
        "to": budget,
        "amount": usd(30_000),
        "confirmed": true,
    });
    world
        .admin_send(Method::POST, "/api/v1/covers", &cover)
        .await;

    // Name, set aside, spent, lent, short, left to save.
    let expected = [
        ("Trip", 183_000, 100_000, 30_000, 30_000, 265_000),
        ("Done", 0, 200_000, 0, 0, 0),
        ("Late", 110_000, 40_000, 0, 0, 110_000),
    ];
    let buckets = read(&world, "/api/v1/buckets").await;
    let shown = buckets["goals"].as_array().unwrap();
    for (id, (name, set_aside, spent, drawn, short, remaining)) in ids.iter().zip(expected) {
        let fields = [
            ("set_aside", set_aside),
            ("spent", spent),
            ("drawn", drawn),
            ("short", short),
            ("remaining", remaining),
        ];
        let uri = format!("/api/v1/plan-items/{}", id.as_str().unwrap());
        let item = read(&world, &uri).await;
        assert_amounts(name, &item["goal"], &fields);
        let bucket = shown.iter().find(|one| one["item"] == *id);
        assert_amounts(name, bucket.expect("a goal has a bucket"), &fields);
    }

    let free = read(&world, "/api/v1/free-money").await;
    assert_eq!(free["currencies"][0]["free_money"], usd(707_000));

    let rows = reported(&world, "2026-09").await;
    let row = |month: &str, name: &str, accrued, spent| {
        (month.to_owned(), name.to_owned(), accrued, spent)
    };
    assert_eq!(
        rows,
        [
            row("2026-09", "Late", 15_993, 40_000),
            row("2026-09", "Trip", 30_000, 0),
            row("2026-10", "Trip", 31_000, 100_000),
            row("2026-11", "Trip", 30_000, 0),
        ]
    );
}
