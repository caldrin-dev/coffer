//! A batch refused for one operation says which, whatever is wrong with it.

use axum::http::{Method, StatusCode};
use serde_json::json;

use super::{account, call, transaction, world};

/// `complete` isn't a review status. The description promises `operations[<index>]: `.
#[tokio::test]
async fn a_batch_names_a_malformed_operation_by_index() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let first = transaction(&world, &checking, "2026-10-01", -1000, "Bakery").await;
    let second = transaction(&world, &checking, "2026-10-02", -2000, "Grocer").await;
    let operations = json!({"operations": [
        {"id": first, "patch": {"review": "reviewed"}},
        {"id": second, "patch": {"review": "complete"}},
    ]});

    let (status, problem) = call(
        &world.server,
        Method::POST,
        "/api/v1/transactions/batch",
        &world.write,
        Some(operations),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    let detail = problem["detail"].as_str().unwrap();
    assert!(!detail.contains("complete"), "what was sent isn't echoed");
    assert!(
        detail.starts_with("operations[1]"),
        "the detail must name the failing operation"
    );
}

/// The second naming of a transaction is what a batch can't hold.
#[tokio::test]
async fn a_batch_names_a_repeated_operation_by_index() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let first = transaction(&world, &checking, "2026-10-01", -1000, "Bakery").await;
    let second = transaction(&world, &checking, "2026-10-02", -2000, "Grocer").await;
    let operations = json!({"operations": [
        {"id": first, "patch": {"review": "reviewed"}},
        {"id": second, "patch": {"review": "reviewed"}},
        {"id": first, "patch": {"review": "unreviewed"}},
    ]});

    let (status, problem) = call(
        &world.server,
        Method::POST,
        "/api/v1/transactions/batch",
        &world.write,
        Some(operations),
    )
    .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let detail = problem["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("operations[2]: "),
        "the detail must name the repeat"
    );
}
