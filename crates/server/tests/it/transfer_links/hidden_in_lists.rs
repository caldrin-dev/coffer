//! A list doesn't tell a token of a link whose other side it can't see (spec §8.12 T3).

use axum::http::{Method, StatusCode};
use coffer_domain::policy::AccountLevel::Transactions;
use serde_json::{Value, json};

use super::{TRANSACTIONS, on, world};

/// Two transfers out of checking, one linked to savings, which the token can't see. Both show it
/// `transfer_link: null`, so both are in its list of transfers without a link.
#[tokio::test]
async fn the_unmatched_list_does_not_tell_of_a_hidden_side() {
    let world = world().await;
    let moves = world.category("Moves", "transfer").await;
    let (outflow, inflow) = world.pair().await;
    let other = world.manual(world.checking, "2026-10-06", -700).await;
    for (leg, minor_units) in [(&outflow, -50_000), (&other, -700)] {
        let splits = json!([{"category": moves, "minor_units": minor_units}]);
        world.splits(leg, &splits).await;
    }
    world.link(&outflow, &inflow).await;
    let token = world.token(vec![on(world.checking, Transactions)]).await;

    let uri = format!("{TRANSACTIONS}/{outflow}");
    let (_, shown) = world.send(Method::GET, &uri, &token, None).await;
    assert_eq!(shown["transfer_link"], Value::Null, "read by its id");
    let uri = format!("{TRANSACTIONS}?unmatched_transfer=true");
    let (status, page) = world.send(Method::GET, &uri, &token, None).await;

    assert_eq!(status, StatusCode::OK);
    let listed: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert!(listed.contains(&other.as_str()), "the one never linked");
    assert!(
        listed.contains(&outflow.as_str()),
        "its absence tells of the link"
    );
}

/// Suggestions take a transaction linked to a hidden one for unlinked, as it reads: both the
/// one asked about and the one suggested.
#[tokio::test]
async fn suggestions_do_not_tell_of_a_hidden_side() {
    let world = world().await;
    let (outflow, inflow) = world.pair().await;
    world.link(&outflow, &inflow).await;
    let euros = world.account("Joint", "checking", "USD").await;
    let arrival = world.manual(euros, "2026-10-05", 50_000).await;
    let token = world
        .token(vec![
            on(world.checking, Transactions),
            on(euros, Transactions),
        ])
        .await;

    for (asked, suggested) in [(&outflow, &arrival), (&arrival, &outflow)] {
        let uri = format!("{TRANSACTIONS}/{asked}/transfer-candidates");
        let (status, page) = world.send(Method::GET, &uri, &token, None).await;
        assert_eq!(status, StatusCode::OK);
        let found: Vec<&str> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect();
        assert!(
            found == [suggested.as_str()],
            "a missing suggestion tells of the link"
        );
    }
}

/// The same from the other side of the link.
#[tokio::test]
async fn the_unmatched_list_keeps_an_inflow_with_a_hidden_side() {
    let world = world().await;
    let moves = world.category("Moves", "transfer").await;
    let (outflow, inflow) = world.pair().await;
    let splits = json!([{"category": moves, "minor_units": 50_000}]);
    world.splits(&inflow, &splits).await;
    world.link(&outflow, &inflow).await;
    let uri = format!("{TRANSACTIONS}?unmatched_transfer=true");

    for (grants, expected) in [
        (vec![on(world.savings, Transactions)], 1),
        (
            vec![
                on(world.savings, Transactions),
                on(world.checking, Transactions),
            ],
            0,
        ),
    ] {
        let token = world.token(grants).await;
        let (status, page) = world.send(Method::GET, &uri, &token, None).await;
        assert_eq!(status, StatusCode::OK);
        let listed = page["items"].as_array().map_or(0, Vec::len);
        assert_eq!(listed, expected, "listed only while a side is hidden");
    }
}
