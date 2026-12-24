//! An agent that goes away while its connection is being made, then sends the same create again,
//! and a bug that panics once the provider gave new credentials.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::identity::Scope;
use coffer_server::http::router;
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::{
    INJECTED_FAILURE_LABEL, SCRIPTED_PANIC, captured_log_text, log_marker,
};
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt as _;

use super::{PLAINTEXT, WAIT, World, world};

const CREATE: &str = "/api/v1/connections/simplefin";
const NEW_ACCESS: &str = "https://user:NEW-ACCESS-MARKER@bridge.example/simplefin";

fn create(token: &SecretToken, label: &str) -> Request<Body> {
    post(
        CREATE,
        token,
        &json!({ "label": label, "setup_token": NEW_ACCESS }),
    )
}

fn post(uri: &str, token: &SecretToken, body: &Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", token.expose_secret()),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", "link-once")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// What `app` answers to `request`.
pub(super) async fn answer(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

impl World {
    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        answer(router(self.server.app_state()), request).await
    }

    /// Sends `request` from a client that goes away while the provider is asked.
    async fn leave_while_connecting(&self, request: Request<Body>) {
        let gate = self.fake.hold_next_connect();
        let sent = tokio::spawn(router(self.server.app_state()).oneshot(request));
        tokio::time::timeout(WAIT, gate.entered()).await.unwrap();
        sent.abort();
        assert!(sent.await.is_err(), "the client left before the answer");
        gate.release();
    }

    /// The answer to `request` once no other with its key is in progress.
    pub(super) async fn send_until_settled(
        &self,
        request: impl Fn() -> Request<Body>,
    ) -> (StatusCode, Value) {
        tokio::time::timeout(WAIT, async {
            loop {
                let (status, body) = self.send(request()).await;
                if body["code"] != "idempotency_in_progress" {
                    return (status, body);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_create_sent_again_after_its_client_left_answers_the_connection_it_made() {
    let world = world().await;
    let (_, token) = world.token(Scope::Write).await;
    world
        .leave_while_connecting(create(&token, "Second bank"))
        .await;

    let (status, body) = world
        .send_until_settled(|| create(&token, "Second bank"))
        .await;

    assert_eq!(status, StatusCode::CREATED);
    let connections = world.server.store.list_connections().await.unwrap();
    assert_eq!(connections.len(), 2, "the seeded one and one more");
    assert!(
        connections
            .iter()
            .any(|connection| body["id"] == connection.id.to_string()),
        "the answer names the connection that was made"
    );
    assert!(world.fake.disconnects().is_empty(), "nothing is given up");
}

#[tokio::test]
async fn a_create_that_fails_after_its_client_left_frees_its_key() {
    let world = world().await;
    let (_, token) = world.token(Scope::Write).await;
    world.server.inject_connection_insert_failure().await;
    world
        .leave_while_connecting(create(&token, INJECTED_FAILURE_LABEL))
        .await;

    let (status, _) = world
        .send_until_settled(|| create(&token, INJECTED_FAILURE_LABEL))
        .await;

    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "the create is performed again"
    );
    assert_eq!(
        world.fake.disconnects().len(),
        2,
        "each attempt gives up what the provider gave it"
    );
}

#[tokio::test]
async fn credentials_are_given_up_when_storing_them_panics() {
    let world = world().await;
    let (_, token) = world.token(Scope::Write).await;
    let marker = log_marker();
    world.fake.panic_next_capabilities();

    let (status, body) = world
        .send(post(
            &format!(
                "/api/v1/connections/{}/simplefin/reconnect",
                world.connection
            ),
            &token,
            &json!({ "setup_token": NEW_ACCESS }),
        ))
        .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["code"], "internal");
    let given_up = world.fake.disconnects();
    assert_eq!(given_up.len(), 1);
    assert!(
        given_up[0].expose_secret() == NEW_ACCESS,
        "the new access is given up"
    );
    let stored = world
        .server
        .store
        .get_connection(world.connection)
        .await
        .unwrap();
    let opened = world
        .server
        .vault
        .open(world.connection, &stored.credentials.unwrap().into())
        .unwrap();
    assert!(opened.expose_secret() == PLAINTEXT, "the old one is kept");
    let log = captured_log_text();
    assert!(log.contains(&marker), "the capture still holds the marker");
    assert!(!log.contains(SCRIPTED_PANIC), "no panic message is logged");
    assert!(!log.contains("NEW-ACCESS-MARKER"), "nor a credential");
}
