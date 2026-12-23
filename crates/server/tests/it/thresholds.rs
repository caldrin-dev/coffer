//! Each currency's thresholds through the real router: the defaults of the currencies in use,
//! set and put back by an admin, audited, and refused alike to a token without the forecast's
//! access.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use axum::http::{Method, StatusCode};
use coffer_domain::audit::{AuditActor, AuditValue};
use coffer_domain::identity::Scope;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::secrets::SecretToken;
use coffer_store::{AuditEvent, AuditFilter, PageRequest};
use serde_json::{Value, json};

use crate::forecast::{World, world};

const LIST: &str = "/api/v1/household/thresholds";

/// A row as the API answers it.
fn row(currency: &str, minor_units: i64, is_default: bool) -> Value {
    json!({"currency": currency, "auto_cover": {
        "amount": {"minor_units": minor_units, "currency": currency},
        "is_default": is_default,
    }})
}

async fn put(
    world: &World,
    token: &SecretToken,
    currency: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let uri = format!("{LIST}/{currency}");
    let (status, text) = world.send(Method::PUT, &uri, token, Some(body)).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn list(world: &World, token: &SecretToken) -> (StatusCode, Value) {
    let (status, text) = world.send(Method::GET, LIST, token, None).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn listed(world: &World) -> Value {
    let (status, answer) = list(world, &world.admin).await;
    assert_eq!(status, StatusCode::OK);
    answer["items"].clone()
}

async fn events(world: &World) -> Vec<AuditEvent> {
    world
        .server
        .store
        .list_audit(
            &AuditFilter {
                entity_type: Some("household".into()),
                ..AuditFilter::default()
            },
            &PageRequest::default(),
        )
        .await
        .unwrap()
        .items
}

/// A token of alice's that sees every account's balance and no transaction.
async fn restricted(world: &World, scope: Scope) -> SecretToken {
    let grants = vec![TokenGrant {
        target: GrantTarget::All,
        level: AccountLevel::Balances,
    }];
    world.token(scope, grants).await
}

#[tokio::test]
async fn thresholds_list_defaults_for_currencies_in_use() {
    let world = world().await;
    assert_eq!(listed(&world).await, json!([]), "no currency in use");
    for (name, currency) in [("Checking", "USD"), ("Futsu", "JPY")] {
        let body = json!({"name": name, "kind": "checking", "currency": currency});
        let (status, _) = world
            .send(Method::POST, "/api/v1/accounts", &world.admin, Some(&body))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{name}");
    }

    assert_eq!(
        listed(&world).await,
        json!([row("JPY", 100, true), row("USD", 10_000, true)]),
        "100 major units each, sorted by currency"
    );

    put(&world, &world.admin, "GBP", &json!({"auto_cover": 1})).await;
    assert_eq!(
        listed(&world).await,
        json!([
            row("GBP", 1, false),
            row("JPY", 100, true),
            row("USD", 10_000, true)
        ]),
        "one set for a currency not in use is listed too"
    );
    let read = world.token(Scope::Read, Vec::new()).await;
    let (status, _) = list(&world, &read).await;
    assert_eq!(status, StatusCode::OK, "a read token may list them");
}

#[tokio::test]
async fn an_admin_sets_and_resets() {
    let world = world().await;

    let (status, answer) = put(&world, &world.admin, "USD", &json!({"auto_cover": 5_000})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, row("USD", 5_000, false), "set");
    for (case, body) in [
        ("an empty patch", json!({})),
        ("the same amount", json!({"auto_cover": 5_000})),
    ] {
        let (status, answer) = put(&world, &world.admin, "USD", &body).await;
        assert_eq!(status, StatusCode::OK, "{case}");
        assert_eq!(answer, row("USD", 5_000, false), "{case} changes nothing");
        assert_eq!(events(&world).await.len(), 1, "{case} writes nothing");
    }

    let (status, answer) = put(&world, &world.admin, "USD", &json!({"auto_cover": null})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, row("USD", 10_000, true), "the default is back");
    assert_eq!(listed(&world).await, json!([]), "and nothing is kept");
    put(&world, &world.admin, "USD", &json!({"auto_cover": null})).await;

    let logged = events(&world).await;
    assert_eq!(logged.len(), 2, "one entry per change");
    let set = AuditValue::from(5_000_i64);
    for (case, before, after) in [
        ("setting it", AuditValue::Null, set.clone()),
        ("putting the default back", set, AuditValue::Null),
    ] {
        let event = logged
            .iter()
            .find(|event| {
                event
                    .changes
                    .iter()
                    .any(|(_, change)| change.before == before && change.after == after)
            })
            .unwrap_or_else(|| panic!("{case} is audited"));
        assert_eq!(event.action, "household.thresholds.set", "{case}");
        assert_eq!(event.entity_id, "household", "{case}");
        assert!(matches!(event.actor, AuditActor::Member { .. }), "{case}");
        let fields: Vec<_> = event.changes.iter().map(|(field, _)| field).collect();
        assert_eq!(fields, ["auto_cover.USD"], "{case}");
    }
}

/// The default's own amount, once set, is a choice: it stays if the default ever moves.
#[tokio::test]
async fn setting_the_default_amount_is_a_choice() {
    let world = world().await;
    let (_, answer) = put(&world, &world.admin, "USD", &json!({"auto_cover": 10_000})).await;
    assert_eq!(answer, row("USD", 10_000, false));
}

#[tokio::test]
async fn a_member_cant_set() {
    let world = world().await;
    for scope in [Scope::Write, Scope::Read] {
        let token = world.token(scope, Vec::new()).await;
        for body in [json!({"auto_cover": 5_000}), json!({})] {
            let (status, _) = put(&world, &token, "USD", &body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{scope:?} needs admin");
        }
    }
    assert!(events(&world).await.is_empty(), "nothing written");
}

/// Which currencies are in use and what is set tell of the whole household, so a token without
/// the forecast's access gets one refusal, whatever is there.
#[tokio::test]
async fn a_restricted_token_neither_reads_nor_sets() {
    let world = world().await;
    let read = restricted(&world, Scope::Read).await;
    let admin = restricted(&world, Scope::Admin).await;
    let before = (
        list(&world, &read).await,
        put(&world, &admin, "USD", &json!({})).await,
    );
    put(&world, &world.admin, "USD", &json!({"auto_cover": 5_000})).await;
    let after = (
        list(&world, &read).await,
        put(&world, &admin, "USD", &json!({})).await,
    );

    assert_eq!(before.0.0, StatusCode::FORBIDDEN, "reading");
    assert_eq!(before.1.0, StatusCode::FORBIDDEN, "setting");
    assert!(before == after, "the same refusals once one is set");
    let (status, _) = put(&world, &admin, "USD", &json!({"auto_cover": null})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "putting the default back");
    assert_eq!(events(&world).await.len(), 1, "nothing else written");
}

#[tokio::test]
async fn out_of_range_is_422() {
    let world = world().await;
    for (case, minor_units) in [
        ("below zero", -1_i64),
        ("above the largest amount", 1_000_000_000_000_001),
    ] {
        let (status, body) = put(
            &world,
            &world.admin,
            "USD",
            &json!({"auto_cover": minor_units}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{case}");
        assert_eq!(
            body["detail"], "a threshold must be between 0 and 10^15 minor units",
            "{case}"
        );
    }
    assert!(events(&world).await.is_empty(), "nothing written");
    for (case, minor_units) in [
        ("always ask", 0_i64),
        ("the largest", 1_000_000_000_000_000),
    ] {
        let (status, _) = put(
            &world,
            &world.admin,
            "USD",
            &json!({"auto_cover": minor_units}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{case}");
    }
}

#[tokio::test]
async fn a_malformed_request_is_400() {
    let world = world().await;
    for (case, currency, body) in [
        ("a lowercase code", "usd", json!({"auto_cover": 1})),
        ("an unknown code", "ZZZ", json!({"auto_cover": 1})),
        ("a fraction", "USD", json!({"auto_cover": 1.5})),
        ("a text amount", "USD", json!({"auto_cover": "1"})),
        ("an unknown field", "USD", json!({"auto_covers": 1})),
    ] {
        let (status, _) = put(&world, &world.admin, currency, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}");
    }
    assert!(events(&world).await.is_empty(), "nothing written");
}
