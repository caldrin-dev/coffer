//! What waiting writes cost everyone else, through the real router: reading, signing in and
//! `/healthz` go on, and recording that a credential was used holds a request up a second
//! at most.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_server::auth::{Check, NewToken};
use coffer_server::http::router;
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::{TestServer, session_of, unlimited_areas};
use coffer_store::Store;
use jiff::SignedDuration;
use secrecy::ExposeSecret as _;
use serde_json::json;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

/// How long a write holds the others up in these tests.
const HELD: Duration = Duration::from_secs(3);

struct World {
    server: TestServer,
    alice: Actor,
    token: SecretToken,
    cookie: SecretToken,
}

/// Admin "alice", signed in, with a token that writes. Neither was used in the last minute.
async fn world() -> World {
    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let mut passkey = server.authenticator();
    let member = passkey.enroll(&link, "alice", "Alice").await;
    let (_, cookie) = passkey.login_with_session("alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(session_of(member)),
    };
    let new = NewToken {
        name: TokenName::parse("claude").unwrap(),
        scope: Scope::Write,
        lifetime: None,
        grants: Vec::new(),
        areas: unlimited_areas(Scope::Write),
    };
    let (_, token) = server
        .agent_tokens
        .create(&alice, Check::AssumedForTests, new)
        .await
        .unwrap();
    server.clock.advance(SignedDuration::from_mins(2));
    World {
        server,
        alice,
        token,
        cookie,
    }
}

/// Holds the turn to write for [`HELD`].
async fn hold(store: &Store) -> JoinHandle<()> {
    let held = store.begin().await.unwrap();
    tokio::spawn(async move {
        tokio::time::sleep(HELD).await;
        drop(held);
    })
}

fn with_token(token: &SecretToken, method: &str, uri: &str, body: Body) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", token.expose_secret()),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .unwrap()
}

async fn status(app: &Router, request: Request<Body>) -> StatusCode {
    app.clone().oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn waiting_writes_leave_reads_and_the_health_check_alone() {
    let world = world().await;
    let app = router(world.server.app_state());
    // Recorded now, so what follows waits for nothing but its own work.
    let me = || with_token(&world.token, "GET", "/api/v1/me", Body::empty());
    assert_eq!(status(&app, me()).await, StatusCode::OK);

    let holding = hold(&world.server.store).await;
    let writes: Vec<_> = (0..12)
        .map(|number| {
            let body = json!({"name": format!("Group {number}")}).to_string();
            let uri = "/api/v1/category-groups";
            let request = with_token(&world.token, "POST", uri, Body::from(body));
            let app = app.clone();
            tokio::spawn(async move { status(&app, request).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let health = Request::get("/healthz").body(Body::empty()).unwrap();

    assert_eq!(status(&app, me()).await, StatusCode::OK);
    assert_eq!(status(&app, health).await, StatusCode::OK);

    assert!(!holding.is_finished(), "a read waited for the writes");
    for write in writes {
        assert_eq!(write.await.unwrap(), StatusCode::CREATED);
    }
}

/// Behind a long write a request goes on unrecorded, and the next one is recorded.
#[tokio::test]
async fn recording_a_use_holds_a_read_up_for_a_second_at_most() {
    let world = world().await;
    let app = router(world.server.app_state());
    let me = || with_token(&world.token, "GET", "/api/v1/me", Body::empty());
    let used = async || {
        let listed = world.server.agent_tokens.list_own(&world.alice).await;
        listed.unwrap()[0].last_used_at
    };

    let holding = hold(&world.server.store).await;
    let asked = Instant::now();
    let (read, session) = tokio::join!(
        status(&app, me()),
        world.server.sessions.resolve(world.cookie.expose_secret())
    );
    let waited = asked.elapsed();

    assert_eq!(read, StatusCode::OK);
    assert_eq!(session.unwrap().member, world.alice.member);
    assert!(waited < Duration::from_secs(2), "{waited:?}");
    assert!(!holding.is_finished(), "a read waited for the write");
    assert_eq!(used().await, None);

    holding.await.unwrap();
    assert_eq!(status(&app, me()).await, StatusCode::OK);
    assert!(used().await.is_some(), "the next request records its use");
}
