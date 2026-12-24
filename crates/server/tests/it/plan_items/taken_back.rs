//! Taking back a change that waits (spec §8.9 R21): a value sent counts from the month asked for
//! on, even when it is the one already in force, and a value left out keeps what waits for it.

use coffer_domain::audit::AuditValue;
use serde_json::{Value, json};

use super::{World, recurring, with, world};

fn every(months: u8, anchor_on: &str) -> Value {
    json!({"type": "recurring", "every": months, "unit": "months", "anchor_on": anchor_on,
           "end_on": null})
}

fn usd(minor_units: i64) -> Value {
    json!({"minor_units": minor_units, "currency": "USD"})
}

/// The names of what the last audit entry says changed.
async fn last_audited(world: &World) -> Vec<String> {
    let events = world.audit().await;
    let changes = events[0].changes.iter();
    changes.map(|(name, _)| name.to_owned()).collect()
}

/// Each schedule of `item` with the month it starts in.
fn schedules(item: &Value) -> Vec<(&Value, &Value)> {
    let held = item["schedules"].as_array().unwrap().iter();
    held.map(|one| (&one["from"], &one["schedule"])).collect()
}

/// The amount `item` holds from its last change on.
fn last_amount(item: &Value) -> &Value {
    &item["versions"].as_array().unwrap().last().unwrap()["amount"]["minor_units"]
}

/// On 10 November 2026: a bill due on the 5th since January, moved to the 28th from December.
async fn bill_waiting() -> (World, String) {
    let world = world_on("2026-11-10").await;
    let bill = with(recurring(world.expense), "schedule", every(1, "2026-01-05"));
    let id = world.create(&bill).await;
    let moved = json!({"schedule": every(1, "2026-01-28"), "effective_from": "next_month"});
    let item = world.patch(&id, &moved).await;
    assert_eq!(item["schedules"][1]["from"], "2026-12", "it waits");
    (world, id)
}

async fn world_on(day: &str) -> World {
    let world = world().await;
    let noon = format!("{day}T12:00:00Z").parse().unwrap();
    world.server.clock.set(noon);
    world
}

/// On 10 November 2026: 300 a quarter from October, made 100 a month from `starts`.
async fn quarter_under_way(starts: &str) -> (World, String) {
    let world = world_on("2026-11-10").await;
    let budget = with(recurring(world.expense), "schedule", every(3, "2026-10-01"));
    let budget = with(
        with(budget, "spending", json!("budget")),
        "amount",
        usd(30_000),
    );
    let id = world.create(&budget).await;
    let monthly = json!({"schedule": every(1, starts), "amount": usd(10_000)});
    world.patch(&id, &monthly).await;
    (world, id)
}

#[tokio::test]
async fn a_bills_own_day_sent_again_drops_the_one_that_waits() {
    for from in ["this_month", "next_month"] {
        let (world, id) = bill_waiting().await;
        let before = world.audit().await.len();

        let back = json!({"schedule": every(1, "2026-01-05"), "effective_from": from});
        let item = world.patch(&id, &back).await;

        assert_eq!(
            schedules(&item),
            [(&Value::Null, &every(1, "2026-01-05"))],
            "{from}"
        );
        assert_eq!(world.audit().await.len(), before + 1, "{from}: one entry");
        assert!(
            last_audited(&world)
                .await
                .iter()
                .any(|name| name == "next_month_schedule" || name == "schedule"),
            "{from}: the entry says what was dropped"
        );
    }
}

/// From this month nothing about this month changed, so the entry names only what waited.
#[tokio::test]
async fn the_audit_says_only_the_waiting_schedule_went() {
    let (world, id) = bill_waiting().await;

    world
        .patch(&id, &json!({"schedule": every(1, "2026-01-05")}))
        .await;

    assert_eq!(
        last_audited(&world).await,
        ["effective_from", "next_month_schedule"]
    );
    let events = world.audit().await;
    let changes = &events[0].changes;
    let (_, dropped) = changes
        .iter()
        .find(|(name, _)| *name == "next_month_schedule")
        .unwrap();
    let read = |value: &AuditValue| -> Value {
        let AuditValue::Text(text) = value else {
            panic!("a schedule is written as text");
        };
        serde_json::from_str(text).unwrap()
    };
    assert_eq!(read(&dropped.before), every(1, "2026-01-28"));
    assert_eq!(read(&dropped.after), every(1, "2026-01-05"));
}

#[tokio::test]
async fn a_quarter_under_way_is_kept_by_sending_it_again() {
    for from in ["this_month", "next_month"] {
        let (world, id) = quarter_under_way("2027-01-01").await;

        let back = json!({"schedule": every(3, "2026-10-01"), "amount": usd(30_000),
                          "effective_from": from});
        let item = world.patch(&id, &back).await;

        assert_eq!(
            schedules(&item),
            [(&Value::Null, &every(3, "2026-10-01"))],
            "{from}"
        );
        assert_eq!(last_amount(&item), 30_000, "{from}");
    }
}

/// Made monthly from March, the quarter under way lasts five months until then. Sent back as the
/// item answers it, it is a quarter again and not a budget every five months.
#[tokio::test]
async fn a_quarter_made_to_last_is_a_quarter_again_once_taken_back() {
    let (world, id) = quarter_under_way("2027-03-01").await;
    let shown = world.patch(&id, &json!({})).await["schedule"].clone();
    assert_eq!(shown, every(5, "2026-10-01"), "until March");

    let item = world.patch(&id, &json!({"schedule": shown})).await;

    assert_eq!(schedules(&item), [(&Value::Null, &every(3, "2026-10-01"))]);
}

#[tokio::test]
async fn an_amount_sent_again_drops_the_one_that_waits() {
    let world = world_on("2026-11-10").await;
    let id = world.create(&recurring(world.expense)).await;
    let rise = json!({"amount": usd(12_000), "tier": "flexible", "effective_from": "next_month"});
    world.patch(&id, &rise).await;

    let item = world.patch(&id, &json!({"amount": usd(4_200)})).await;

    assert_eq!(item["amount"], usd(4_200));
    assert_eq!(last_amount(&item), 4_200, "from December too");
    let versions = item["versions"].as_array().unwrap();
    assert_eq!(versions.last().unwrap()["tier"], "flexible", "not sent");
    let audited = last_audited(&world).await;
    assert!(
        audited.contains(&"next_month_amount_minor".to_owned()),
        "{audited:?}"
    );
}

#[tokio::test]
async fn what_is_left_out_keeps_what_waits() {
    let (world, id) = bill_waiting().await;
    let rise = json!({"amount": usd(12_000), "effective_from": "next_month"});
    world.patch(&id, &rise).await;

    let item = world
        .patch(&id, &json!({"name": "Water", "tier": "essentials"}))
        .await;

    assert_eq!(item["schedules"][1]["schedule"], every(1, "2026-01-28"));
    assert_eq!(last_amount(&item), 12_000);
}

/// What waits, sent again from this month as a budget does with its next date, changes nothing.
#[tokio::test]
async fn sending_what_already_waits_writes_nothing() {
    let (world, id) = quarter_under_way("2027-01-01").await;
    let before = world.audit().await.len();

    let same = json!({"schedule": every(1, "2027-01-01"), "amount": usd(10_000)});
    let item = world.patch(&id, &same).await;

    assert_eq!(item["schedules"][1]["from"], "2027-01");
    assert_eq!(world.audit().await.len(), before);
}
