//! Requests that find every place for claiming a setup token taken: what they wait for, and that
//! one refused, gone or no longer allowed meanwhile has spent nothing.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, Uri, header};
use coffer_domain::identity::Scope;
use coffer_domain::ids::{AgentTokenId, ConnectionId};
use coffer_domain::time::Clock as _;
use coffer_server::cli::serve_with;
use coffer_server::http::idempotency::{self, CreateRequest, IdempotencyKey};
use coffer_server::http::problem::Problem;
use coffer_server::http::router;
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::CallGate;
use coffer_store::{IDEMPOTENCY_PENDING_LIFETIME, IdempotencyOwner, Reservation};
use jiff::SignedDuration;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::{PLAINTEXT, WAIT, World, world};

/// How many setup tokens are claimed at once.
const PLACES: usize = 4;

type Answer = JoinHandle<(StatusCode, Value)>;

fn request(method: Method, uri: &str, token: &SecretToken, body: &Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", token.expose_secret()),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// A create sent under the idempotency key `key`.
fn create(token: &SecretToken, key: &str) -> Request<Body> {
    let body = json!({ "label": "Second bank", "setup_token": PLAINTEXT });
    let mut request = request(Method::POST, "/api/v1/connections/simplefin", token, &body);
    request
        .headers_mut()
        .insert("Idempotency-Key", key.parse().unwrap());
    request
}

fn reconnect(connection: ConnectionId) -> String {
    format!("/api/v1/connections/{connection}/simplefin/reconnect")
}

/// Creates that hold every place, each waiting for the bridge.
struct Full {
    gates: Vec<CallGate>,
    answers: Vec<Answer>,
}

impl Full {
    /// Lets the bridge answer all of them, and checks that each made its connection.
    async fn finish(self) {
        for gate in &self.gates {
            gate.release();
        }
        for answer in self.answers {
            assert_eq!(settled(answer).await.0, StatusCode::CREATED);
        }
    }
}

async fn settled(answer: Answer) -> (StatusCode, Value) {
    tokio::time::timeout(WAIT, answer).await.unwrap().unwrap()
}

impl World {
    /// Sends `request` from a client of its own.
    fn sent(&self, request: Request<Body>) -> Answer {
        let app = router(self.server.app_state());
        tokio::spawn(super::closed_tab::answer(app, request))
    }

    async fn fill_places(&self, token: &SecretToken) -> Full {
        let (mut gates, mut answers) = (Vec::new(), Vec::new());
        for n in 0..PLACES {
            let gate = self.fake.hold_next_connect();
            answers.push(self.sent(create(token, &format!("holder-{n}"))));
            tokio::time::timeout(WAIT, gate.entered()).await.unwrap();
            gates.push(gate);
        }
        Full { gates, answers }
    }

    /// Whether `key` is reserved for the credential `agent`, or for alice's session.
    async fn reserved(&self, agent: Option<AgentTokenId>, key: &str) -> bool {
        let owner = IdempotencyOwner {
            member: self.alice.member,
            agent,
        };
        // Rolled back: it only asks.
        let mut tx = self.server.store.begin().await.unwrap();
        let now = self.server.clock.now();
        let answer = tx.reserve_idempotency(owner, key, [0; 32], now).await;
        !matches!(answer.unwrap(), Reservation::Fresh)
    }

    /// Sends one more create, and returns once its key is reserved: all it does next is wait.
    async fn queue(&self, id: AgentTokenId, token: &SecretToken) -> Answer {
        let queued = self.sent(create(token, "queued"));
        tokio::time::timeout(WAIT, async {
            while !self.reserved(Some(id), "queued").await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        queued
    }

    async fn connections(&self) -> usize {
        self.server.store.list_connections().await.unwrap().len()
    }
}

#[tokio::test]
async fn a_server_told_to_stop_claims_no_queued_token() {
    let world = world().await;
    let (id, token) = world.token(Scope::Write).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(serve_with(world.server.app_state(), listener, async {
        let _ = stopped.await;
    }));
    let full = world.fill_places(&token).await;
    let queued = world.queue(id, &token).await;

    stop.send(()).unwrap();
    // Well before the queue's own limit, which gives the same answer.
    let (status, body) = tokio::time::timeout(WAIT / 2, queued)
        .await
        .expect("the stop ends the queue")
        .unwrap();

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "busy");
    full.finish().await;
    tokio::time::timeout(WAIT, serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        world.connections().await,
        1 + PLACES,
        "the seeded one and those already being made"
    );
}

/// The refusal says `not_started`, so whoever sends the same again may be sure that the token is
/// unspent, the key free and no connection made.
#[tokio::test]
async fn a_create_that_got_no_place_says_it_was_not_started_and_was_not() {
    let world = world().await;
    let (id, token) = world.token(Scope::Write).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(serve_with(world.server.app_state(), listener, async {
        let _ = stopped.await;
    }));
    let full = world.fill_places(&token).await;
    let queued = world.queue(id, &token).await;

    stop.send(()).unwrap();
    let (_, refused) = settled(queued).await;

    assert_eq!(refused["code"], "busy");
    assert_eq!(refused["outcome"], "not_started");
    assert_eq!(refused["retry_after"], 10);
    assert!(!world.reserved(Some(id), "queued").await, "its key is free");
    full.finish().await;
    let served = tokio::time::timeout(WAIT, serving).await.unwrap();
    served.unwrap().unwrap();
    // The bridge answers every token at once now, so one more claimed would have made one more.
    assert_eq!(world.connections().await, 1 + PLACES);
}

#[tokio::test]
async fn a_token_revoked_while_its_create_is_queued_claims_nothing() {
    let world = world().await;
    let (_, holder) = world.token(Scope::Write).await;
    let (id, token) = world.token(Scope::Write).await;
    let full = world.fill_places(&holder).await;
    let queued = world.queue(id, &token).await;

    world
        .server
        .agent_tokens
        .revoke(&world.alice, id)
        .await
        .unwrap();
    full.finish().await;

    assert_eq!(settled(queued).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(world.connections().await, 1 + PLACES);
    assert!(
        world.fake.disconnects().is_empty(),
        "nothing was claimed, so nothing is given up"
    );
}

#[tokio::test]
async fn a_client_that_leaves_the_queue_frees_its_key_and_claims_nothing() {
    let world = world().await;
    let (id, token) = world.token(Scope::Write).await;
    let full = world.fill_places(&token).await;
    let queued = world.queue(id, &token).await;

    queued.abort();
    assert!(queued.await.is_err(), "the client left the queue");
    full.finish().await;
    assert_eq!(world.connections().await, 1 + PLACES);
    let (status, _) = world.send_until_settled(|| create(&token, "queued")).await;

    assert_eq!(status, StatusCode::CREATED, "its retry is performed");
    assert_eq!(world.connections().await, 2 + PLACES);
}

#[tokio::test]
async fn a_token_that_may_not_reconnect_is_refused_without_waiting() {
    let world = world().await;
    let (_, holder) = world.token(Scope::Write).await;
    let (_, reader) = world.token(Scope::Read).await;
    let full = world.fill_places(&holder).await;

    let refused = world.sent(request(
        Method::POST,
        &reconnect(world.connection),
        &reader,
        &json!({ "setup_token": PLAINTEXT }),
    ));

    assert_eq!(settled(refused).await.0, StatusCode::FORBIDDEN);
    full.finish().await;
}

#[tokio::test]
async fn setup_tokens_being_claimed_do_not_hold_up_a_removal() {
    let world = world().await;
    let (_, token) = world.token(Scope::Write).await;
    let full = world.fill_places(&token).await;

    let removed = world
        .server
        .sync
        .remove_connection(&world.alice, world.connection);
    tokio::time::timeout(WAIT / 2, removed)
        .await
        .expect("the removal has a place of its own")
        .unwrap();

    full.finish().await;
}

/// For any create: a key held so long that a retry took it over is the retry's.
#[tokio::test]
async fn a_create_that_fails_after_its_key_was_taken_over_leaves_it_reserved() {
    let world = world().await;
    let state = world.server.app_state();
    let uri = Uri::from_static("/api/v1/categories");
    let fails_late = async |_| {
        world
            .server
            .clock
            .advance(IDEMPOTENCY_PENDING_LIFETIME + SignedDuration::from_secs(1));
        let owner = IdempotencyOwner {
            member: world.alice.member,
            agent: None,
        };
        let hash = state.idempotency.hash(&Method::POST, uri.path(), b"{}");
        let mut tx = state.store.begin().await.unwrap();
        let now = world.server.clock.now();
        let taken = tx.reserve_idempotency(owner, "slow", hash.unwrap(), now);
        assert_eq!(taken.await.unwrap(), Reservation::Fresh);
        tx.commit().await.unwrap();
        Err::<(), _>(Problem::not_found())
    };
    let request = CreateRequest {
        key: IdempotencyKey::parse(b"slow"),
        method: &Method::POST,
        uri: &uri,
        body: b"{}",
    };

    let failed =
        idempotency::create(&state, &world.alice, request, async || Ok(()), fails_late).await;

    assert!(failed.is_err());
    assert!(world.reserved(None, "slow").await, "the retry still runs");
}

/// For any create: the key is freed by work that goes on without the request.
#[tokio::test]
async fn a_client_that_leaves_while_its_failed_create_frees_the_key_leaves_it_free() {
    let world = world().await;
    let state = world.server.app_state();
    let uri = Uri::from_static("/api/v1/categories");
    let request = CreateRequest {
        key: IdempotencyKey::parse(b"left-early"),
        method: &Method::POST,
        uri: &uri,
        body: b"{}",
    };
    // The create fails holding the write lock, which freeing its key needs.
    let (failed, failing) = oneshot::channel();
    let fails = async |_| {
        let lock = state.store.begin().await.unwrap();
        assert!(failed.send(lock).is_ok(), "the test waits for the lock");
        Err::<(), _>(Problem::not_found())
    };
    let creating = idempotency::create(&state, &world.alice, request, async || Ok(()), fails);
    let lock = tokio::select! {
        biased;
        _ = creating => panic!("it waits for the lock"),
        lock = failing => lock.unwrap(),
    };
    drop(lock);

    tokio::time::timeout(WAIT, async {
        while world.reserved(None, "left-early").await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the key is free");
}
