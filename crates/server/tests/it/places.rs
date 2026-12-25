//! The places requests run in (limits spec §3), through the real router: which a request takes,
//! that one credential's flood isn't felt by another, that a write waits for the one before it,
//! and that every place comes back once the work is over, and not before.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::AgentTokenId;
use coffer_server::auth::{COOKIE_NAME, Check, NewToken};
use coffer_server::http::{TEST_READ, TEST_REPORT, router, router_with_test_work};
use coffer_server::places::{Entry, Limits, Needs, Places};
use coffer_server::secrets::{SecretToken, TokenKind, mint};
use coffer_server::testkit::{
    FakeProvider, TEST_PUBLIC_URL, TestServer, panic_with_marker, session_of, unlimited_areas,
};
use coffer_store::Credential;
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

use crate::mcp::{Answer, request_to_mcp, tool};
use crate::write_line::writers_in_line;

const NO_BODY: Value = Value::Null;

/// How long anything here may take before the test fails.
const WAIT: Duration = Duration::from_secs(20);

const NOWHERE: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

struct World {
    server: TestServer,
    provider: Arc<FakeProvider>,
    alice: Actor,
}

async fn world() -> World {
    let (server, provider) = TestServer::with_fake_provider().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let mut passkey = server.authenticator();
    let member = passkey.enroll(&link, "alice", "Alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(session_of(member)),
    };
    World {
        server,
        provider,
        alice,
    }
}

/// A token and its id.
struct Asker {
    id: AgentTokenId,
    token: SecretToken,
}

impl Asker {
    fn credential(&self) -> Credential {
        Credential::Agent(self.id)
    }

    fn request(&self, method: Method, uri: &str, body: &Value) -> Request<Body> {
        let bearer = format!("Bearer {}", self.token.expose_secret());
        let body = if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap()
    }
}

impl World {
    /// A token used once, so that recording its use isn't among what follows.
    async fn asker(&self) -> Asker {
        let new = NewToken {
            name: TokenName::parse("planner").unwrap(),
            scope: Scope::Write,
            lifetime: None,
            grants: Vec::new(),
            areas: unlimited_areas(Scope::Write),
        };
        let tokens = &self.server.agent_tokens;
        let made = tokens.create(&self.alice, Check::AssumedForTests, new);
        let (record, token) = made.await.unwrap();
        let asker = Asker {
            id: record.id,
            token,
        };
        let (status, _) = self
            .call(&asker, Method::GET, "/api/v1/me", &Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK);
        asker
    }

    fn app(&self) -> Router {
        router(self.server.app_state())
    }

    async fn call(
        &self,
        asker: &Asker,
        method: Method,
        uri: &str,
        body: &Value,
    ) -> (StatusCode, Value) {
        answer(self.app(), asker.request(method, uri, body)).await
    }

    /// The same, without waiting for it.
    fn sent(
        &self,
        asker: &Asker,
        method: Method,
        uri: &str,
        body: &Value,
    ) -> JoinHandle<(StatusCode, Value)> {
        tokio::spawn(answer(self.app(), asker.request(method, uri, body)))
    }

    fn entered(&self, asker: &Asker) -> usize {
        self.server.places.entered(asker.credential())
    }

    /// Waits until every place is free and no credential has a record.
    async fn all_given_back(&self) {
        let reports = Limits::default().reports;
        let places = &self.server.places;
        eventually(|| places.credentials() == 0 && places.free_reports() == reports).await;
    }
}

async fn answer(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn eventually(mut holds: impl FnMut() -> bool) {
    let waiting = async {
        while !holds() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(WAIT, waiting).await.unwrap();
}

const TURN: Needs = Needs {
    turn: true,
    ..Needs::NOTHING
};
const REPORT: Needs = Needs {
    report: true,
    ..Needs::NOTHING
};
const RUNNING: Needs = Needs {
    running: true,
    ..Needs::NOTHING
};

/// One place of each kind, so that whoever needs a taken one is refused, and soon.
const ONE_OF_EACH: Limits = Limits {
    running: 1,
    entries: 3,
    reports: 2,
    wait: Duration::from_millis(50),
};

/// Which places a request waits for, a letter each: the credential's write (t)urn, its (s)hare
/// of the reports, a (r)unning place and a report (p)lace; and an (e)ntry. Found by taking all of
/// one kind and seeing whether the request is refused.
async fn waits_for(world: &World, credential: Credential, send: impl AsyncFn() -> bool) -> String {
    let places = &world.server.places;
    let taken = async |by: Credential, needs| places.enter(by).unwrap().hold(needs).await.unwrap();
    let mut found = String::new();
    for (letter, needs) in [('t', TURN), ('s', REPORT), ('r', RUNNING)] {
        let _held = taken(credential, needs).await;
        if send().await {
            found.push(letter);
        }
    }
    let stranger = || Credential::Agent(AgentTokenId::new());
    let held = [
        taken(stranger(), REPORT).await,
        taken(stranger(), REPORT).await,
    ];
    if send().await {
        found.push('p');
    }
    drop(held);
    let _entries: Vec<Arc<Entry>> = (0..ONE_OF_EACH.entries)
        .map(|_| places.enter(credential).unwrap())
        .collect();
    if send().await {
        found.push('e');
    }
    found
}

fn is_refused(status: StatusCode) -> bool {
    [
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::TOO_MANY_REQUESTS,
    ]
    .contains(&status)
}

#[tokio::test]
async fn a_running_request_takes_the_places_of_its_routes_class() {
    let mut world = world().await;
    world.server.places = Arc::new(Places::new(ONE_OF_EACH));
    let asker = world.asker().await;
    let rule = format!("/api/v1/rules/{NOWHERE}");
    for (method, uri, expected) in [
        (Method::GET, rule.clone(), "re"),
        (Method::HEAD, rule.clone(), "re"),
        (Method::PATCH, rule.clone(), "tre"),
        (Method::DELETE, rule.clone(), "tre"),
        (Method::OPTIONS, rule.clone(), ""),
        (Method::PUT, rule.clone(), ""),
        (Method::POST, format!("{rule}/apply"), "re"),
        (Method::HEAD, "/api/v1/forecast".into(), "srpe"),
        (Method::POST, "/api/v1/forecast/what-if".into(), "srpe"),
        (
            Method::DELETE,
            format!("/api/v1/connections/{NOWHERE}"),
            "e",
        ),
        (Method::GET, "/api/v1/changes".into(), "re"),
        (Method::HEAD, "/api/v1/changes?since=x&wait=25".into(), "re"),
        (Method::GET, "/api/v1/server".into(), ""),
        (Method::GET, "/api/v1/nowhere".into(), ""),
    ] {
        let send = async || {
            let body = json!({});
            is_refused(world.call(&asker, method.clone(), &uri, &body).await.0)
        };
        let found = waits_for(&world, asker.credential(), send).await;
        assert_eq!(found, expected, "{method} {uri}");
    }

    let sessions = &world.server.sessions;
    let cookie = sessions.create(world.alice.member).await.unwrap();
    let session = sessions.resolve(cookie.expose_secret()).await.unwrap();
    let cookie = format!("{COOKIE_NAME}={}", cookie.expose_secret());
    let rule = format!("/rules/{NOWHERE}");
    for (method, uri, expected) in [
        (Method::GET, rule.as_str(), "srpe"),
        (Method::POST, rule.as_str(), "tre"),
        (Method::HEAD, "/plan", "srpe"),
        (Method::GET, "/transactions", "re"),
        (Method::GET, "/healthz", ""),
        (Method::GET, "/nowhere", ""),
    ] {
        let send = async || {
            let request = Request::builder()
                .method(method.clone())
                .uri(uri)
                .header(header::COOKIE, &cookie)
                .header(header::ORIGIN, TEST_PUBLIC_URL)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::empty())
                .unwrap();
            is_refused(answer(world.app(), request).await.0)
        };
        let found = waits_for(&world, Credential::from(&session.via), send).await;
        assert_eq!(found, expected, "{method} {uri}");
    }
}

#[tokio::test]
async fn a_tool_takes_the_places_of_its_operation_and_only_its_tokens() {
    let mut world = world().await;
    world.server.places = Arc::new(Places::new(ONE_OF_EACH));
    let (asker, other) = (world.asker().await, world.asker().await);
    let places = &world.server.places;
    let whoami = async |asker: &Asker| tool(&world.server, &asker.token, "whoami", json!({})).await;

    let entry = places.enter(asker.credential()).unwrap();
    let held = entry.hold(RUNNING).await.unwrap();
    let Answer::Problem(problem) = whoami(&asker).await else {
        panic_with_marker();
    };
    assert_eq!(problem["code"], "busy");
    assert_eq!(problem["outcome"], "not_started");
    assert_eq!(problem["retry_after"], 5);
    assert!(matches!(whoami(&other).await, Answer::Value(_)));

    let more = [(); 2].map(|()| places.enter(asker.credential()).unwrap());
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let list = request_to_mcp(&asker.token).body(Body::from(list.to_string()));
    let (status, problem) = answer(world.app(), list.unwrap()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(problem["code"], "rate_limited");
    drop((held, more));

    for (name, expected) in [
        ("whoami", "re"),
        ("create_category_group", "tre"),
        ("get_forecast", "srpe"),
        ("what_if_forecast", "srpe"),
        ("create_cover", "tsrpe"),
    ] {
        let send = async || {
            let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": {}}});
            let call = request_to_mcp(&asker.token).body(Body::from(call.to_string()));
            let reply = crate::mcp::send(&world.server, call.unwrap()).await;
            // A tool refused for want of a place says so in its result.
            is_refused(reply.status) || reply.text.contains("not_started")
        };
        let found = waits_for(&world, asker.credential(), send).await;
        assert_eq!(found, expected, "{name}");
    }
}

/// Work that waits inside its handler until the test lets it go on.
#[derive(Clone, Default)]
struct Gate(Arc<GateState>);

#[derive(Default)]
struct GateState {
    inside: AtomicUsize,
    open: watch::Sender<bool>,
}

impl Gate {
    /// The router, whose [`TEST_READ`] and [`TEST_REPORT`] wait at this gate.
    fn router(&self, world: &World) -> Router {
        let gate = self.clone();
        router_with_test_work(world.server.app_state(), async move || {
            gate.0.inside.fetch_add(1, Ordering::SeqCst);
            let mut open = gate.0.open.subscribe();
            open.wait_for(|open| *open).await.unwrap();
            gate.0.inside.fetch_sub(1, Ordering::SeqCst);
        })
    }

    /// How many wait at it now.
    fn inside(&self) -> usize {
        self.0.inside.load(Ordering::SeqCst)
    }

    fn open(&self) {
        self.0.open.send_replace(true);
    }

    fn close(&self) {
        self.0.open.send_replace(false);
    }
}

/// 64 at once: 32 are let in and work one or two at a time, 32 are refused at once.
#[tokio::test]
async fn sixty_four_reports_of_one_token_leave_another_its_places() {
    let world = world().await;
    let (busy, other) = (world.asker().await, world.asker().await);
    let gate = Gate::default();
    let app = gate.router(&world);
    let share = Limits::default().reports - 1;
    let sent: Vec<_> = (0..64)
        .map(|_| busy.request(Method::GET, TEST_REPORT, &NO_BODY))
        .map(|request| tokio::spawn(answer(app.clone(), request)))
        .collect();
    let answered = || sent.iter().filter(|one| one.is_finished()).count();
    // The refused are answered at once. All but one of the report places are taken.
    eventually(|| answered() == 32 && gate.inside() == share).await;
    assert_eq!(world.entered(&busy), 32);

    // Each has only what the held reports leave it: neither could wait for them and be answered.
    for uri in ["/api/v1/me", "/api/v1/forecast?horizon_months=12"] {
        let answer = world.call(&other, Method::GET, uri, &Value::Null);
        let (status, _) = tokio::time::timeout(WAIT, answer).await.unwrap();
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    assert_eq!(
        (answered(), gate.inside()),
        (32, share),
        "all are still held"
    );

    gate.open();
    let (mut done, mut refused) = (0, 0);
    for one in sent {
        let (status, body) = one.await.unwrap();
        if status == StatusCode::OK {
            done += 1;
            continue;
        }
        refused += 1;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body["code"], "rate_limited");
        assert_eq!(body["outcome"], "not_started");
        assert_eq!(body["retry_after"], 1);
        let detail = body["detail"].as_str().unwrap();
        assert!(detail.contains("This token already has 32 requests in progress"));
    }
    assert_eq!((done, refused), (32, 32));
    world.all_given_back().await;
}

/// The app's opening, the most that normal use has at once: 7 side by side.
#[tokio::test]
async fn seven_at_once_never_wait_for_a_running_place() {
    let world = world().await;
    let phone = world.asker().await;
    let gate = Gate::default();
    let app = gate.router(&world);
    let sent = |uri| {
        tokio::spawn(answer(
            app.clone(),
            phone.request(Method::GET, uri, &NO_BODY),
        ))
    };

    let reads: Vec<_> = (0..7).map(|_| sent(TEST_READ)).collect();
    eventually(|| gate.inside() == 7).await;
    gate.open();
    for read in reads {
        assert_eq!(read.await.unwrap().0, StatusCode::OK);
    }

    // The opening's are reports: those that wait for each other leave places to read in.
    gate.close();
    let reports: Vec<_> = (0..7).map(|_| sent(TEST_REPORT)).collect();
    eventually(|| world.entered(&phone) == 7 && gate.inside() > 0).await;
    let me = world.call(&phone, Method::GET, "/api/v1/me", &NO_BODY);
    let (status, _) = tokio::time::timeout(WAIT, me).await.unwrap();
    assert_eq!(status, StatusCode::OK);
    gate.open();
    for report in reports {
        assert_eq!(report.await.unwrap().0, StatusCode::OK);
    }
    world.all_given_back().await;
}

#[tokio::test]
async fn a_write_waits_for_the_one_before_it_that_waits_14_seconds_for_the_lock() {
    let world = world().await;
    let asker = world.asker().await;
    let groups = "/api/v1/category-groups";
    let lock = world.server.store.begin().await.unwrap();
    let first = world.sent(&asker, Method::POST, groups, &json!({"name": "Home"}));
    writers_in_line(&world.server.store, 1).await;
    let second = world.sent(&asker, Method::POST, groups, &json!({"name": "Work"}));
    eventually(|| world.entered(&asker) == 2).await;
    // The second waits for the first's turn, not in the line everyone shares.
    writers_in_line(&world.server.store, 1).await;

    // Both wait for the clock or each other here, and nothing for the database.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(14)).await;
    tokio::time::resume();
    assert!(!first.is_finished() && !second.is_finished());
    drop(lock);

    for write in [first, second] {
        let (status, _) = tokio::time::timeout(WAIT, write).await.unwrap().unwrap();
        assert_eq!(status, StatusCode::CREATED);
    }
    world.all_given_back().await;
}

/// Of one credential only one write is in the line everyone shares, so it takes 12 to have 12.
#[tokio::test]
async fn writes_of_twelve_tokens_in_line_leave_reads_and_the_health_check_alone() {
    let world = world().await;
    let (reader, mut writers) = (world.asker().await, Vec::new());
    for _ in 0..12 {
        writers.push(world.asker().await);
    }
    let lock = world.server.store.begin().await.unwrap();
    let create = |(number, asker): (usize, &Asker)| {
        let group = json!({"name": format!("Group {number}")});
        world.sent(asker, Method::POST, "/api/v1/category-groups", &group)
    };
    let sent: Vec<_> = writers.iter().enumerate().map(create).collect();
    writers_in_line(&world.server.store, 12).await;
    for uri in ["/api/v1/me", "/healthz"] {
        let answer = answer(world.app(), reader.request(Method::GET, uri, &NO_BODY));
        let (status, _) = tokio::time::timeout(WAIT, answer).await.unwrap();
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    writers_in_line(&world.server.store, 12).await;
    drop(lock);
    for write in sent {
        assert_eq!(write.await.unwrap().0, StatusCode::CREATED);
    }
    world.all_given_back().await;
}

#[tokio::test]
async fn places_come_back_when_the_client_leaves_and_on_a_panic() {
    let world = world().await;
    let asker = world.asker().await;
    let request = || asker.request(Method::GET, TEST_REPORT, &NO_BODY);

    let gate = Gate::default();
    let free = world.server.places.free_reports();
    let open = tokio::spawn(answer(gate.router(&world), request()));
    eventually(|| gate.inside() == 1).await;
    assert_eq!(world.server.places.free_reports(), free - 1);
    assert_eq!(world.entered(&asker), 1);
    open.abort();
    world.all_given_back().await;

    let state = world.server.app_state();
    let panics = router_with_test_work(state, async || -> StatusCode { panic_with_marker() });
    let (status, _) = answer(panics, request()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    world.all_given_back().await;
}

#[tokio::test]
async fn a_token_ended_while_its_request_waits_gets_nothing() {
    let world = world().await;
    let asker = world.asker().await;
    let mut held = Vec::new();
    for _ in 0..Limits::default().running {
        let entry = world.server.places.enter(asker.credential()).unwrap();
        held.push(entry.hold(RUNNING).await.unwrap());
    }
    let waits = world.sent(&asker, Method::GET, "/api/v1/me", &Value::Null);
    eventually(|| world.entered(&asker) == held.len() + 1).await;
    let tokens = &world.server.agent_tokens;
    tokens.revoke(&world.alice, asker.id).await.unwrap();
    drop(held);
    assert_eq!(waits.await.unwrap().0, StatusCode::UNAUTHORIZED);
    world.all_given_back().await;
}

#[tokio::test]
async fn a_strangers_flood_never_asks_for_a_place() {
    let mut world = world().await;
    let (member, ended) = (world.asker().await, world.asker().await);
    let tokens = &world.server.agent_tokens;
    tokens.revoke(&world.alice, ended.id).await.unwrap();
    let made_up = Asker {
        id: AgentTokenId::new(),
        token: mint(TokenKind::Agent),
    };
    // Nobody is let in, so whoever asked for a place is refused with a 429 and counted.
    let nobody = Limits {
        entries: 0,
        ..Limits::default()
    };
    world.server.places = Arc::new(Places::new(nobody));

    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let to_mcp = |asker: &Asker| {
        let request = request_to_mcp(&asker.token).body(Body::from(list.to_string()));
        answer(world.app(), request.unwrap())
    };
    for stranger in [&ended, &made_up] {
        for _ in 0..5 {
            let refused = world.call(stranger, Method::GET, "/api/v1/forecast", &NO_BODY);
            assert_eq!(refused.await.0, StatusCode::UNAUTHORIZED);
            assert_eq!(to_mcp(stranger).await.0, StatusCode::UNAUTHORIZED);
            let cookie = format!("{COOKIE_NAME}={}", stranger.token.expose_secret());
            let page = Request::builder().uri("/plan");
            let page = page.header(header::COOKIE, cookie).body(Body::empty());
            let (status, _) = answer(world.app(), page.unwrap()).await;
            assert_ne!(status, StatusCode::TOO_MANY_REQUESTS);
        }
    }
    assert_eq!(world.server.places.take_refused(), None);

    let refused = world.call(&member, Method::GET, "/api/v1/forecast", &NO_BODY);
    assert_eq!(refused.await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(to_mcp(&member).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(world.server.places.take_refused().unwrap().too_many, 2);
}

/// The client leaves while the bank is asked: what was asked for goes on, and so do its places.
#[tokio::test]
async fn an_entry_is_kept_until_the_providers_work_has_ended() {
    let world = world().await;
    let asker = world.asker().await;
    let gate = world.provider.hold_next_connect();
    let body = json!({"label": "Bank", "setup_token": "made-up"});
    let uri = "/api/v1/connections/simplefin";
    let sent = world.sent(&asker, Method::POST, uri, &body);
    tokio::time::timeout(WAIT, gate.entered()).await.unwrap();
    sent.abort();
    assert!(sent.await.unwrap_err().is_cancelled());
    assert_eq!(world.entered(&asker), 1, "the bank is still asked");
    gate.release();
    world.all_given_back().await;
}

/// A create that failed, or whose client left while it waited to write, frees its key in the line
/// everyone shares: until then it is the credential's one write, client or not.
#[tokio::test]
async fn a_key_is_freed_with_the_places_of_its_create() {
    let groups = "/api/v1/category-groups";
    for (case, name) in [("refused", ""), ("dropped", "Home")] {
        let world = world().await;
        let (asker, store) = (world.asker().await, &world.server.store);
        let create = |name| {
            let mut request = asker.request(Method::POST, groups, &json!({"name": name}));
            let key = HeaderValue::from_static("once");
            request.headers_mut().insert("idempotency-key", key);
            tokio::spawn(answer(world.app(), request))
        };
        let lock = store.begin().await.unwrap();
        let first = create(name);
        writers_in_line(store, 1).await;
        // Next in line, so the key is reserved and then all else waits.
        let next = tokio::spawn({
            let store = store.clone();
            async move { store.begin().await.unwrap() }
        });
        writers_in_line(store, 2).await;
        drop(lock);
        let lock = next.await.unwrap();
        writers_in_line(store, 1).await;

        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert_eq!(world.entered(&asker), 1, "{case}: the key isn't free yet");
        let second = create("Home");
        eventually(|| world.entered(&asker) == 2).await;
        writers_in_line(store, 1).await;
        drop(lock);
        let (status, _) = tokio::time::timeout(WAIT, second).await.unwrap().unwrap();
        assert_eq!(status, StatusCode::CREATED, "{case}");
        world.all_given_back().await;
    }
}

#[tokio::test]
async fn a_rules_run_keeps_its_places_until_it_has_ended() {
    let world = world().await;
    let asker = world.asker().await;
    let made = async |uri: &str, body: Value| {
        let (status, made) = world.call(&asker, Method::POST, uri, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{uri}");
        made["id"].as_str().unwrap().to_owned()
    };
    let group = made("/api/v1/category-groups", json!({"name": "Home"})).await;
    let category = json!({"group": group, "name": "Repairs", "kind": "expense"});
    let category = made("/api/v1/categories", category).await;
    // Something to fill, or the run would have nothing to write.
    let account = json!({"name": "Everyday", "kind": "checking", "currency": "USD"});
    let account = made("/api/v1/accounts", account).await;
    let purchase = json!({"account": account, "posted_on": "2027-01-10",
        "minor_units": -100, "description": "SHOP"});
    made("/api/v1/transactions", purchase).await;
    let rule = json!({"match_kind": "contains", "pattern": "SHOP", "category": category});
    let rule = made("/api/v1/rules", rule).await;

    let lock = world.server.store.begin().await.unwrap();
    let uri = format!("/api/v1/rules/{rule}/apply");
    let sent = world.sent(&asker, Method::POST, &uri, &Value::Null);
    // The run is in its own task by the time it waits in line to write.
    writers_in_line(&world.server.store, 1).await;
    sent.abort();
    assert!(sent.await.unwrap_err().is_cancelled());
    assert_eq!(world.entered(&asker), 1, "the rule still runs");
    drop(lock);
    world.all_given_back().await;
}
