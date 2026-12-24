//! `from` and `to` of `GET /api/v1/audit`, given more finely than the milliseconds coffer keeps.

use axum::http::Method;
use serde_json::{Value, json};

use crate::net_worth::{World, world};

async fn accounts_made(world: &World, range: &str) -> usize {
    let uri = format!("/api/v1/audit?entity_type=account&{range}");
    let (status, text) = world.send(Method::GET, &uri, &world.admin, None).await;
    assert!(status.is_success(), "the log answers");
    let page: Value = serde_json::from_str(&text).unwrap_or_default();
    page["items"].as_array().map_or(0, Vec::len)
}

/// Made at 12:00:00.123: before 12:00:00.1235, and not at or after it.
#[tokio::test]
async fn a_bound_within_a_millisecond_is_kept_exactly() {
    let world = world().await;
    let made_at = "2026-12-01T12:00:00.123Z".parse().ok();
    world
        .server
        .clock
        .set(made_at.unwrap_or_else(|| panic!("an instant")));
    world
        .holding_with("Everyday", "checking", "USD", json!({}))
        .await;
    let all = accounts_made(&world, "to=2026-12-01T12:00:00.124Z").await;
    assert_eq!(all, 1, "in whole milliseconds");

    let bound = "2026-12-01T12:00:00.123500Z";
    let before = accounts_made(&world, &format!("to={bound}")).await;
    let after = accounts_made(&world, &format!("from={bound}")).await;

    assert_eq!((before, after), (1, 0), "before the bound, not after it");
}
