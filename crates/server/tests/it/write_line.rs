//! What waiting writes cost everyone else, through the real router: reading and `/healthz` go
//! on, and recording that a credential was used waits in line for a second at most. However
//! that wait ends, a credential that ended meanwhile lets nobody in.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::future::{Future, poll_fn};
use std::task::Poll;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::AgentTokenId;
use coffer_domain::time::Clock as _;
use coffer_server::auth::{AuthError, COOKIE_NAME, Check, NewToken};
use coffer_server::http::router;
use coffer_server::secrets::{SecretToken, TokenKind};
use coffer_server::testkit::{TestServer, session_of, unlimited_areas};
use coffer_store::{Credential as AskedWith, SessionRecord, Store, StoreTx};
use jiff::SignedDuration;
use secrecy::ExposeSecret as _;
use serde_json::json;
use tokio::time::{sleep, timeout};
use tower::ServiceExt as _;

use crate::mcp::request_to_mcp;

/// Far less than the 15 s a write waits, far more than anything here needs that doesn't wait
/// for one.
pub const SOON: Duration = Duration::from_secs(8);

struct World {
    server: TestServer,
    alice: Actor,
    token_id: AgentTokenId,
    token: SecretToken,
    cookie: SecretToken,
}

#[derive(Debug, Clone, Copy)]
enum Credential {
    Token,
    Session,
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
    let (record, token) = server
        .agent_tokens
        .create(&alice, Check::AssumedForTests, new)
        .await
        .unwrap();
    server.clock.advance(SignedDuration::from_mins(2));
    World {
        server,
        alice,
        token_id: record.id,
        token,
        cookie,
    }
}

impl World {
    async fn resolve(&self, credential: Credential) -> Result<Actor, AuthError> {
        let server = &self.server;
        match credential {
            Credential::Token => {
                let bearer = self.token.expose_secret();
                server.agent_tokens.resolve(bearer).await
            }
            Credential::Session => server.sessions.resolve(self.cookie.expose_secret()).await,
        }
    }

    /// The session as it is stored.
    async fn session(&self) -> SessionRecord {
        let server = &self.server;
        let cookie = self.cookie.expose_secret();
        let hash = server.key.hash(TokenKind::Session, cookie);
        let now = server.clock.now();
        server.store.find_live_session(&hash, now).await.unwrap()
    }

    async fn token_last_used(&self) -> Option<jiff::Timestamp> {
        let token = self.server.store.get_agent_token(self.token_id).await;
        token.unwrap().last_used_at
    }

    /// Who `credential` lets in when a write in progress does `change` once the request waits
    /// to record its use. With `then_another`, a second write, ahead of the request in the
    /// line, goes on until the request has its answer.
    async fn let_in_after(
        &self,
        credential: Credential,
        then_another: bool,
        change: impl AsyncFnOnce(&mut StoreTx),
    ) -> Result<Actor, AuthError> {
        let store = &self.server.store;
        let mut first = store.begin().await.unwrap();
        let mut second = Box::pin(store.begin());
        if then_another {
            let begun = poll_fn(|cx| Poll::Ready(second.as_mut().poll(cx).is_ready())).await;
            assert!(!begun, "the second write didn't wait for the first");
        }
        let writes = async {
            writers_in_line(store, if then_another { 2 } else { 1 }).await;
            change(&mut first).await;
            first.commit().await.unwrap();
            if then_another {
                Some(second.await.unwrap())
            } else {
                None
            }
        };
        let both = async { tokio::join!(self.resolve(credential), writes) };
        let (answer, _second) = timeout(SOON, both)
            .await
            .expect("the request had no answer");
        answer
    }
}

/// Until `count` writers wait in the line of `store`.
pub async fn writers_in_line(store: &Store, count: usize) {
    let waiting = async {
        while store.waiting_writers_for_tests().in_line != count {
            sleep(Duration::from_millis(1)).await;
        }
    };
    let reached = timeout(SOON, waiting).await;
    reached.expect("another number of writers waits");
}

/// Asks `request` twice, the second a few seconds after the first, both reading the same last
/// use and waiting behind one write to record theirs. Returns when the first was asked.
pub async fn asked_twice_at_once<F: Future>(
    server: &TestServer,
    request: impl Fn() -> F,
) -> (jiff::Timestamp, F::Output, F::Output) {
    let store = &server.store;
    let held = store.begin().await.unwrap();
    let asked = server.clock.now();
    let later = async {
        writers_in_line(store, 1).await;
        server.clock.advance(SignedDuration::from_secs(5));
        let release = async {
            writers_in_line(store, 2).await;
            held.commit().await.unwrap();
        };
        tokio::join!(request(), release).0
    };
    let both = async { tokio::join!(request(), later) };
    let (first, second) = timeout(SOON, both).await.expect("a request had no answer");
    (asked, first, second)
}

#[tokio::test]
async fn two_requests_at_once_record_one_use() {
    for credential in [Credential::Token, Credential::Session] {
        let world = world().await;

        let (asked, first, second) =
            asked_twice_at_once(&world.server, || world.resolve(credential)).await;
        first.unwrap();
        second.unwrap();

        let recorded = match credential {
            Credential::Token => world.token_last_used().await.unwrap(),
            Credential::Session => world.session().await.last_seen_at,
        };
        assert_eq!(recorded, asked, "{credential:?}");
    }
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
    let answer = timeout(SOON, app.clone().oneshot(request)).await;
    answer
        .expect("a request waited for a write")
        .unwrap()
        .status()
}

#[tokio::test]
async fn waiting_writes_leave_reads_and_the_health_check_alone() {
    let world = world().await;
    let app = router(world.server.app_state());
    // Recorded now, so what follows waits for nothing but its own work.
    let me = || with_token(&world.token, "GET", "/api/v1/me", Body::empty());
    assert_eq!(status(&app, me()).await, StatusCode::OK);

    let held = world.server.store.begin().await.unwrap();
    let writes: Vec<_> = (0..12)
        .map(|number| {
            let body = json!({"name": format!("Group {number}")}).to_string();
            let uri = "/api/v1/category-groups";
            let request = with_token(&world.token, "POST", uri, Body::from(body));
            let app = app.clone();
            tokio::spawn(async move { app.oneshot(request).await.unwrap().status() })
        })
        .collect();
    writers_in_line(&world.server.store, 12).await;
    let health = Request::get("/healthz").body(Body::empty()).unwrap();

    assert_eq!(status(&app, me()).await, StatusCode::OK);
    assert_eq!(status(&app, health).await, StatusCode::OK);

    writers_in_line(&world.server.store, 12).await;
    drop(held);
    for write in writes {
        assert_eq!(write.await.unwrap(), StatusCode::CREATED);
    }
}

/// What the busiest moment is told from: a request is its credential's, by API, MCP or page,
/// from its credential's check to its answer, and one in line for the write lock waits.
#[tokio::test]
async fn requests_are_counted_for_their_credential_and_those_in_line_apart() {
    let world = world().await;
    let store = &world.server.store;
    let app = router(world.server.app_state());
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}).to_string();
    let mcp = request_to_mcp(&world.token).body(Body::from(list)).unwrap();
    let cookie = format!("{COOKIE_NAME}={}", world.cookie.expose_secret());
    let page = Request::get("/more").header(header::COOKIE, cookie);
    assert_eq!(status(&app, mcp).await, StatusCode::OK);
    let page = status(&app, page.body(Body::empty()).unwrap()).await;
    let nobody = Request::get("/api/v1/me").body(Body::empty()).unwrap();
    assert_eq!(status(&app, nobody).await, StatusCode::UNAUTHORIZED);

    let before = store.take_busiest().credentials;
    assert_eq!(page, StatusCode::OK);
    assert_eq!(before.len(), 2, "one token and one session");
    assert!(before.iter().all(|one| one.requests == 1));
    assert_eq!(store.take_busiest().credentials, [], "answered, so ended");

    let held = store.begin().await.unwrap();
    let body = Body::from(json!({"name": "Group"}).to_string());
    let write = with_token(&world.token, "POST", "/api/v1/category-groups", body);
    let write = tokio::spawn(app.clone().oneshot(write));
    writers_in_line(store, 1).await;
    let me = with_token(&world.token, "GET", "/api/v1/me", Body::empty());
    assert_eq!(status(&app, me).await, StatusCode::OK);
    drop(held);
    assert_eq!(write.await.unwrap().unwrap().status(), StatusCode::CREATED);

    let busiest = store.take_busiest();
    let [one] = busiest.credentials.as_slice() else {
        panic!("only the token asked")
    };
    assert_eq!(one.credential, AskedWith::Agent(world.token_id));
    assert_eq!(one.requests, 2);
    // The write that waited was not running while the other request was.
    assert_eq!((one.running.peak, one.waiting.peak), (1, 1));
    assert_eq!(busiest.writers_in_line, 1);
    assert_eq!(store.take_busiest().credentials, [], "all ended");
}

/// The numbers are only ever logged at `debug`, so without it no request is counted.
#[tokio::test]
async fn nothing_is_counted_for_a_credential_unless_debug_is_logged() {
    let world = world().await;
    let store = &world.server.store;
    let app = router(world.server.app_state());
    let info = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::sink)
        .finish();
    let _info = tracing::subscriber::set_default(info);
    // Recorded now, so the write below waits for nothing but its own work.
    let me = with_token(&world.token, "GET", "/api/v1/me", Body::empty());
    assert_eq!(status(&app, me).await, StatusCode::OK);

    let held = store.begin().await.unwrap();
    let body = Body::from(json!({"name": "Group"}).to_string());
    let write = with_token(&world.token, "POST", "/api/v1/category-groups", body);
    let write = tokio::spawn(app.clone().oneshot(write));
    writers_in_line(store, 1).await;
    drop(held);
    assert_eq!(write.await.unwrap().unwrap().status(), StatusCode::CREATED);

    assert_eq!(store.take_busiest().credentials, []);
}

/// Behind a long write a request goes on unrecorded after its second in line, and the next one
/// is recorded.
#[tokio::test]
async fn a_use_that_waits_a_second_in_line_is_left_to_the_next_request() {
    let world = world().await;
    let session_before = world.session().await;
    assert_eq!(world.token_last_used().await, None);

    let held = world.server.store.begin().await.unwrap();
    let asked = Instant::now();
    let both = async {
        tokio::join!(
            world.resolve(Credential::Token),
            world.resolve(Credential::Session)
        )
    };
    let (token, session) = timeout(SOON, both)
        .await
        .expect("a use held its request up");
    let waited = asked.elapsed();

    assert_eq!(token.unwrap().member, world.alice.member);
    assert_eq!(session.unwrap().member, world.alice.member);
    assert!(waited >= Duration::from_secs(1), "{waited:?}");
    assert_eq!(world.token_last_used().await, None);
    let skipped = world.session().await;
    assert_eq!(skipped.last_seen_at, session_before.last_seen_at);
    assert_eq!(skipped.idle_expires_at, session_before.idle_expires_at);

    held.commit().await.unwrap();
    world.resolve(Credential::Token).await.unwrap();
    world.resolve(Credential::Session).await.unwrap();

    let now = world.server.clock.now();
    assert_eq!(world.token_last_used().await, Some(now));
    let recorded = world.session().await;
    assert_eq!(recorded.last_seen_at, now);
    assert_eq!(
        recorded.idle_expires_at - session_before.idle_expires_at,
        now - session_before.last_seen_at
    );
}

/// The end is saved, but another write keeps the request from recording its use, which is
/// where it would have met it.
#[tokio::test]
async fn a_token_revoked_before_another_write_is_refused() {
    let world = world().await;
    let now = world.server.clock.now();

    let answer = world
        .let_in_after(Credential::Token, true, async |tx| {
            tx.revoke_agent_token(world.token_id, now).await.unwrap();
        })
        .await;

    assert!(matches!(answer, Err(AuthError::Unauthenticated)));
}

#[tokio::test]
async fn a_session_ended_before_another_write_is_refused() {
    let world = world().await;
    let session = world.session().await.id;

    let answer = world
        .let_in_after(Credential::Session, true, async |tx| {
            tx.delete_session(session).await.unwrap();
        })
        .await;

    assert!(matches!(answer, Err(AuthError::Unauthenticated)));
}

#[tokio::test]
async fn a_session_that_idles_out_while_it_waits_is_refused() {
    let world = world().await;

    let answer = world
        .let_in_after(Credential::Session, true, async |_| {
            world
                .server
                .clock
                .advance(SignedDuration::from_hours(24 * 8));
        })
        .await;

    assert!(matches!(answer, Err(AuthError::Unauthenticated)));
}

/// Whether or not the use is recorded in the end.
#[tokio::test]
async fn a_member_disabled_while_a_use_waits_is_refused() {
    for credential in [Credential::Token, Credential::Session] {
        for then_another in [false, true] {
            let world = world().await;
            let now = world.server.clock.now();

            let answer = world
                .let_in_after(credential, then_another, async |tx| {
                    let member = world.alice.member;
                    tx.set_member_disabled(member, now).await.unwrap();
                })
                .await;

            assert!(
                matches!(answer, Err(AuthError::Unauthenticated)),
                "{credential:?}, another write after: {then_another}"
            );
        }
    }
}

#[tokio::test]
async fn a_role_changed_while_a_use_waits_is_the_one_let_in() {
    for credential in [Credential::Token, Credential::Session] {
        for then_another in [false, true] {
            let world = world().await;

            let answer = world
                .let_in_after(credential, then_another, async |tx| {
                    let member = world.alice.member;
                    tx.set_member_role(member, Role::Member).await.unwrap();
                })
                .await;

            assert_eq!(
                answer.unwrap().role,
                Role::Member,
                "{credential:?}, another write after: {then_another}"
            );
        }
    }
}
