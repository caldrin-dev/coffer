//! Covers of a month that is over: what still changes them, what is said of one that pays for
//! nothing, and when it can be taken back.

use serde_json::{Value, json};

use super::super::{monthly, noon, outflow, with, world};
use super::later_changes::NOVEMBER;
use super::{cover, figures, from};

fn weekly() -> Value {
    json!({"type": "recurring", "every": 1, "unit": "weeks", "anchor_on": "2026-11-05"})
}

/// Lessons of 100.00 a week, four in November, lend 250.00 of their 400.00. In December their
/// schedule changes, which leaves November as it was, but for an end day in it, which takes away
/// the dates since. The bucket that was covered keeps all it was given either way, and the lessons
/// plan nothing less than 0.
#[tokio::test]
async fn a_source_whose_schedule_changes_leaves_what_it_covered() {
    for (name, schedule, planned) in [
        ("monthly", monthly("2026-11-05"), Some(15_000)),
        (
            "ended after one",
            with(weekly(), "end_on", json!("2026-11-10")),
            Some(0),
        ),
        ("from December", monthly("2026-12-05"), Some(15_000)),
    ] {
        let world = world().await;
        let plan = world.overspent().await;
        let lessons = world.expense("Lessons").await;
        let lessons = outflow("Lessons", 10_000, lessons, &weekly());
        let lessons = world.item(&with(lessons, "tier", json!("flexible"))).await;
        let big = world
            .spent_budget(plan.checking, "Big", 10_000, 35_000)
            .await;
        world.cover(&cover(&from(&lessons), &big, 25_000)).await;
        world.server.clock.set(noon("2026-12-10"));
        world.balance(plan.checking, "2026-12-09", 1_000_000).await;
        let before = world.read(NOVEMBER).await;
        assert_eq!(figures(&before, "Big"), [35_000, 35_000, 0, 0], "{name}");

        world.change(&lessons, &json!({"schedule": schedule})).await;

        let after = world.read(NOVEMBER).await;
        assert_eq!(figures(&after, "Big"), figures(&before, "Big"), "{name}");
        let listed = after["buckets"].as_array().unwrap();
        let lessons = listed.iter().find(|bucket| bucket["name"] == "Lessons");
        let has = lessons.map(|bucket| bucket["planned"]["minor_units"].as_i64().unwrap());
        assert_eq!(has, planned, "{name}");
    }
}
