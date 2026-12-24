//! What a person reads around a change of schedule: the answers that look ahead over it, the month
//! turning or the household's zone moving while it waits, and an item paused through it.

use serde_json::{Value, json};

use super::super::super::super::{monthly, noon, usd};
use super::{Household, caution_kinds, figures, has_bucket, months};

impl Household {
    async fn is_now(&self, now: &str) {
        self.world.server.clock.set(now.parse().unwrap());
    }

    async fn item_of(&self, item: &Value) -> Value {
        self.read(&format!("/api/v1/plan-items/{}", item.as_str().unwrap()))
            .await
    }
}

/// The first day of each of the item's schedules, by the month it holds from.
fn held(item: &Value) -> Vec<(Option<&str>, &str)> {
    let schedules = item["schedules"].as_array().unwrap().iter();
    schedules
        .map(|one| {
            let anchor_on = one["schedule"]["anchor_on"].as_str().unwrap();
            (one["from"].as_str(), anchor_on)
        })
        .collect()
}

/// What the cash projection stands at on each of `days`.
fn stands_at<const N: usize>(projection: &Value, days: [&str; N]) -> [i64; N] {
    let line = projection["currencies"][0]["days"].as_array().unwrap();
    days.map(|on| {
        let day = line.iter().find(|day| day["on"] == on).unwrap();
        day["projected"]["minor_units"].as_i64().unwrap()
    })
}

/// Rent of 1,000 due on the 5th, paid 1,080 on 5 October. On the 20th it moves to the 28th from
/// next month: October is paid as it was, 5 November holds nothing back any more, and the money
/// leaves on 28 November.
#[tokio::test]
async fn the_answers_that_look_ahead_move_only_the_months_to_come() {
    let home = Household::on("2026-10-20", &["2026-10-19"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-05")).await;
    home.spend(&[("2026-09-05", 100_000), ("2026-10-05", 108_000)])
        .await;
    let coming = async || {
        let free = home.read("/api/v1/free-money").await;
        let need = &free["currencies"][0]["still_need"];
        ["must_pay_this_month", "must_pay_coming"]
            .map(|field| need[field]["minor_units"].as_i64().unwrap())
    };
    let looked_at = async || home.read("/api/v1/needs-a-look").await["entries"].clone();
    let days = [
        "2026-10-20",
        "2026-11-05",
        "2026-11-28",
        "2026-12-05",
        "2026-12-28",
    ];
    let projected = async || stands_at(&home.world.projection().await, days);
    assert_eq!(coming().await, [0, 100_000]);
    let entries = looked_at().await;
    assert!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["kind"] == "bill_differs"),
        "80 more than planned"
    );
    let [now, ..] = projected().await;
    assert_eq!(
        projected().await,
        [
            now,
            now - 100_000,
            now - 100_000,
            now - 200_000,
            now - 200_000
        ]
    );

    home.change(
        &rent,
        &json!({"schedule": monthly("2026-01-28"), "effective_from": "next_month"}),
    )
    .await;

    assert_eq!(coming().await, [0, 0]);
    assert_eq!(looked_at().await, entries);
    assert_eq!(
        projected().await,
        [now, now, now - 100_000, now - 100_000, now - 200_000]
    );
    assert!(!caution_kinds(&home.world.forecast().await).contains(&"bill_unpaid_last_month"));
}

/// Rent due on the 12th, to be due on the 28th from November. On 10 November that is this month's
/// day, and another change from then on leaves October as it was.
#[tokio::test]
async fn a_waiting_schedule_starts_when_the_month_turns() {
    let home = Household::on("2026-10-20", &["2026-10-19"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-12")).await;
    home.spend(&[("2026-10-12", 100_000)]).await;
    home.settle(&rent, "2026-10").await;
    home.change(
        &rent,
        &json!({"schedule": monthly("2026-01-28"), "effective_from": "next_month"}),
    )
    .await;

    home.world.server.clock.set(noon("2026-11-10"));

    let item = home.item_of(&rent).await;
    assert_eq!(item["schedule"]["anchor_on"], "2026-01-28");
    let october = [100_000, 100_000, 0, 0];
    assert_eq!(figures(&home.month("2026-10").await, "Rent"), october);

    let item = home
        .change(&rent, &json!({"schedule": monthly("2026-01-20")}))
        .await;
    assert_eq!(
        held(&item),
        [(None, "2026-01-12"), (Some("2026-11"), "2026-01-20")]
    );
    assert_eq!(figures(&home.month("2026-10").await, "Rent"), october);
    assert_eq!(home.settled_months(&rent).await, ["2026-10"]);
}

/// The evening of 31 October, already 1 November in Auckland. A rent's day and amount wait for
/// November, then for December once the household is in Auckland. Back in UTC it is October again:
/// its day is the one it had, what waits still waits, and a change from October reaches every month
/// after it.
#[tokio::test]
async fn a_zone_that_moves_the_month_keeps_what_waits() {
    let home = Household::on("2026-10-31", &["2026-10-30"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-05")).await;
    home.is_now("2026-10-31T20:00:00Z").await;
    let from_next = |day: &str, minor: i64| json!({"schedule": monthly(day), "amount": usd(minor), "effective_from": "next_month"});
    home.change(&rent, &from_next("2026-01-15", 110_000)).await;

    home.world
        .settings(&json!({"timezone": "Pacific/Auckland"}))
        .await;
    let item = home.item_of(&rent).await;
    assert_eq!(item["schedule"]["anchor_on"], "2026-01-15", "November's");
    home.change(&rent, &from_next("2026-01-25", 120_000)).await;

    home.world.settings(&json!({"timezone": "UTC"})).await;
    let item = home.item_of(&rent).await;
    assert_eq!(item["schedule"]["anchor_on"], "2026-01-05", "October's");
    assert_eq!(
        held(&item),
        [
            (None, "2026-01-05"),
            (Some("2026-11"), "2026-01-15"),
            (Some("2026-12"), "2026-01-25"),
        ]
    );

    let item = home.change(&rent, &json!({"tier": "essentials"})).await;
    let versions = item["versions"].as_array().unwrap().iter();
    let amounts: Vec<(Option<&str>, i64, &str)> = versions
        .map(|one| {
            let minor = one["amount"]["minor_units"].as_i64().unwrap();
            (one["from"].as_str(), minor, one["tier"].as_str().unwrap())
        })
        .collect();
    assert_eq!(
        amounts,
        [
            (None, 100_000, "must_pay"),
            (Some("2026-10"), 100_000, "essentials"),
            (Some("2026-11"), 110_000, "essentials"),
            (Some("2026-12"), 120_000, "essentials"),
        ]
    );

    let item = home
        .change(&rent, &json!({"schedule": monthly("2026-01-20")}))
        .await;
    assert_eq!(
        held(&item),
        [(None, "2026-01-05"), (Some("2026-10"), "2026-01-20")]
    );
}

/// The same evening, with only the amount waiting for December: back in October, another tier
/// still leaves it waiting.
#[tokio::test]
async fn a_zone_that_moves_the_month_keeps_an_amount_that_waits() {
    let home = Household::on("2026-10-31", &["2026-10-30"]).await;
    let rent = home.bill("Rent", 100_000, &monthly("2026-01-05")).await;
    home.is_now("2026-10-31T20:00:00Z").await;
    home.world
        .settings(&json!({"timezone": "Pacific/Auckland"}))
        .await;
    home.change(
        &rent,
        &json!({"amount": usd(120_000), "effective_from": "next_month"}),
    )
    .await;
    home.world.settings(&json!({"timezone": "UTC"})).await;

    let item = home.change(&rent, &json!({"tier": "essentials"})).await;

    let last = item["versions"].as_array().unwrap().last().unwrap();
    assert_eq!(last["from"], "2026-12");
    assert_eq!(last["amount"], usd(120_000));
    assert_eq!(last["tier"], "essentials");
}

/// A gym due on the 5th, paid in September, is paused in October, moved to the 20th while it is,
/// and taken up again in November: September and October have the 5th, and September its mark.
#[tokio::test]
async fn a_pause_around_a_change_leaves_past_months_alone() {
    let home = Household::on("2026-10-10", &["2026-10-09"]).await;
    let gym = home.bill("Gym", 5_000, &monthly("2026-01-05")).await;
    home.settle(&gym, "2026-09").await;
    home.change(&gym, &json!({"active": false})).await;
    assert!(!has_bucket(&home.month("2026-10").await, "Gym"));

    home.world.server.clock.set(noon("2026-11-10"));
    home.change(&gym, &json!({"schedule": monthly("2026-01-20")}))
        .await;
    let item = home.change(&gym, &json!({"active": true})).await;

    assert_eq!(
        held(&item),
        [(None, "2026-01-05"), (Some("2026-11"), "2026-01-20")]
    );
    assert_eq!(home.settled_months(&gym).await, ["2026-09"]);
    assert_eq!(
        home.planned("2026-09", 3).await,
        months(&[("2026-09", 5_000), ("2026-10", 5_000), ("2026-11", 5_000)])
    );
}
