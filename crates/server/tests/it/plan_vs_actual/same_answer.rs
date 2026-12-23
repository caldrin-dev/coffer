//! The forecast and plan versus actual say the same of what a budget has left once the bills in
//! its category are paid (spec §8.9 R9, R9a, R9b), through the router.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::{World, budget, monthly, usd, world};

/// Bills of the 5th, from November on, beside a 500.00 budget in one category, and what was
/// posted there in November, with an answer worked out by hand.
struct Case {
    name: &'static str,
    bills: &'static [i64],
    settled: Option<&'static str>,
    posted: &'static [(&'static str, i64)],
    spent: i64,
}

const CASES: &[Case] = &[
    Case {
        name: "a paid bill",
        bills: &[100_000],
        settled: None,
        posted: &[("2026-11-05", 102_000), ("2026-11-06", 5_000)],
        spent: 5_000,
    },
    Case {
        name: "an unclear payment leaves the bill's amount",
        bills: &[45_000],
        settled: None,
        posted: &[("2026-11-05", 48_000)],
        spent: 45_000,
    },
    Case {
        name: "settled as paid, with a payment that fits",
        bills: &[45_000],
        settled: Some("paid"),
        posted: &[("2026-11-05", 48_000), ("2026-11-06", 5_000)],
        spent: 5_000,
    },
    Case {
        name: "settled as paid, in two parts",
        bills: &[10_000],
        settled: Some("paid"),
        posted: &[
            ("2026-11-05", 5_000),
            ("2026-11-06", 5_000),
            ("2026-11-07", 700),
        ],
        spent: 700,
    },
    Case {
        name: "settled as paid, with less spent than the bill",
        bills: &[10_000],
        settled: Some("paid"),
        posted: &[("2026-11-05", 6_000)],
        spent: 0,
    },
    Case {
        name: "settled as skipped",
        bills: &[10_000],
        settled: Some("skipped"),
        posted: &[("2026-11-05", 10_000), ("2026-11-06", 5_000)],
        spent: 15_000,
    },
    Case {
        name: "two bills, one of them paid",
        bills: &[100_000, 20_000],
        settled: None,
        posted: &[("2026-11-05", 100_000), ("2026-11-06", 5_000)],
        spent: 5_000,
    },
];

/// What spending took off the budget in the forecast as of today.
async fn reduced_by(world: &World) -> Value {
    let (status, text) = world
        .send(Method::GET, "/api/v1/forecast", &world.admin, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let forecast: Value = serde_json::from_str(&text).unwrap();
    forecast["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|line| line["name"] == "Upkeep")
        .unwrap()["reduced_by"]
        .clone()
}

#[tokio::test]
async fn a_budget_has_the_same_left_in_both_answers() {
    for case in CASES {
        let world = world().await;
        let checking = world.checking().await;
        world
            .admin_send(
                Method::PUT,
                &format!("/api/v1/accounts/{checking}/balances/2026-11-15"),
                &json!({"minor_units": 500_000}),
            )
            .await;
        let home = world.expense("Home").await;
        world.item(&budget("Upkeep", 50_000, home)).await;
        for &minor_units in case.bills {
            let bill = monthly("Bill", "outflow", minor_units, home, "2026-11-05");
            let bill = world.item(&bill).await;
            if let Some(kind) = case.settled {
                world.settle(&bill, "2026-11", kind).await;
            }
        }
        for &(on, minor_units) in case.posted {
            world.posted(checking, on, -minor_units, home).await;
        }

        let report = world.report("from=2026-11&months=1").await;

        let name = case.name;
        let expected = usd(case.spent);
        assert_eq!(reduced_by(&world).await, expected, "forecast: {name}");
        assert_eq!(
            report["rollovers"][0]["spent"], expected,
            "rollover: {name}"
        );
    }
}
