//! The cover tools, on a household with a budget over its plan and one with money left.

use axum::http::{Method, StatusCode};
use coffer_domain::time::Clock as _;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::{Case, Household, api, get, id};

/// What each cover takes: small enough that every token's covers fit.
const AMOUNT: i64 = 100;

/// Makes the overspend and two covers of it, one for the tool to take back and one for the API,
/// and answers the cover tools' cases.
pub(super) async fn cover_cases(household: &Household) -> Vec<Case> {
    let Household {
        server,
        write,
        account,
        group,
        ..
    } = household;
    let today = server.clock.now().to_zoned_datetime(TimeZone::UTC).date();
    let create = async |uri: &str, body: Value| {
        let (status, created) = api(server, write, Method::POST, uri, Some(&body)).await;
        assert_eq!(status, StatusCode::CREATED, "{uri}");
        id(&created)
    };
    let mut budgets = Vec::new();
    for (name, planned) in [("Fun", 1_000), ("Hobbies", 100_000)] {
        let category = create(
            "/api/v1/categories",
            json!({"group": group, "name": name, "kind": "expense"}),
        )
        .await;
        let item = create(
            "/api/v1/plan-items",
            json!({"name": name, "category": category, "spending": "budget",
                   "amount": {"minor_units": planned, "currency": "USD"},
                   "direction": "outflow",
                   "schedule": {"type": "recurring", "every": 1, "unit": "months",
                                "anchor_on": "2026-01-01"}}),
        )
        .await;
        budgets.push((item, category));
    }
    let [(over, spent_in), (spare, _)] = budgets.as_slice() else {
        panic!("two budgets");
    };
    let purchase = create(
        "/api/v1/transactions",
        json!({"account": account, "posted_on": today, "minor_units": -5_000,
               "description": "Games"}),
    )
    .await;
    let (status, _) = api(
        server,
        write,
        Method::PATCH,
        &format!("/api/v1/transactions/{purchase}"),
        Some(&json!({"splits": [{"category": spent_in, "minor_units": -5_000}]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the purchase is filed");
    let cover = json!({"from": {"kind": "bucket", "item": spare}, "to": over,
                       "amount": {"minor_units": AMOUNT, "currency": "USD"}});
    // Spending counts up to the latest balance, so the account needs one dated today.
    let (status, _) = api(
        server,
        write,
        Method::PUT,
        &format!("/api/v1/accounts/{account}/balances/{today}"),
        Some(&json!({"minor_units": 495_000})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the balance is recorded");
    let by_tool = create("/api/v1/covers", cover.clone()).await;
    let by_api = create("/api/v1/covers", cover.clone()).await;
    vec![
        get("list_covers", json!({}), "/api/v1/covers"),
        Case {
            tool: "remove_cover",
            arguments: json!({"cover_id": by_tool}),
            method: Method::DELETE,
            uri: format!("/api/v1/covers/{by_api}"),
            body: None,
        },
        Case {
            tool: "create_cover",
            arguments: cover.clone(),
            method: Method::POST,
            uri: "/api/v1/covers".to_owned(),
            body: Some(cover),
        },
    ]
}
