//! The places requests run in (limits spec §3), through the real router: which a request takes,
//! that one credential's flood isn't felt by another, that a write waits for the one before it,
//! and that every place comes back once the work is over, and not before.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::accounts::AccountKind;
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::AgentTokenId;
use coffer_domain::money::Currency;
use coffer_server::auth::{COOKIE_NAME, Check, NewToken};
use coffer_server::http::{router, router_with_test_report};
use coffer_server::ledger::accounts::NewAccountInput;
use coffer_server::places::{Entry, Limits, Needs, Places};
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::{
    FakeProvider, TEST_PUBLIC_URL, TestServer, event_signal, panic_with_marker, session_of,
    unlimited_areas,
};
use coffer_store::Credential;
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

use crate::mcp::{Answer, request_to_mcp, tool};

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
        (Method::POST, format!("{rule}/apply"), "re"),
        (Method::HEAD, "/api/v1/forecast".into(), "srpe"),
        (Method::POST, "/api/v1/forecast/what-if".into(), "srpe"),
        (
            Method::DELETE,
            format!("/api/v1/connections/{NOWHERE}"),
            "e",
        ),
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

    let _more = [(); 2].map(|()| places.enter(asker.credential()).unwrap());
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let list = request_to_mcp(&asker.token).body(Body::from(list.to_string()));
    let (status, problem) = answer(world.app(), list.unwrap()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(problem["code"], "rate_limited");
    drop(held);
}

/// 64 at once: 32 are let in and work one or two at a time, 32 are refused at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixty_four_reports_of_one_token_leave_another_quick() {
    let world = world().await;
    let (busy, other) = (world.asker().await, world.asker().await);
    let input = NewAccountInput {
        name: "Everyday".into(),
        kind: AccountKind::Checking,
        currency: Currency::parse("USD").unwrap(),
        liquidity: None,
        include_in_net_worth: None,
        include_in_forecast: None,
        belongs_to: None,
        beneficiary: None,
        opening_balance: None,
    };
    let account = world
        .server
        .ledger
        .create_account(&world.alice, input, None);
    let account = account.await.unwrap().id.to_string();
    for number in 1..=200 {
        let purchase = json!({"account": account, "posted_on": "2027-01-10",
            "minor_units": -number, "description": "Old receipt"});
        let made = world.call(&busy, Method::POST, "/api/v1/transactions", &purchase);
        assert_eq!(made.await.0, StatusCode::CREATED);
    }

    let report = "/api/v1/forecast?horizon_months=12";
    let sent: Vec<_> = (0..64)
        .map(|_| world.sent(&busy, Method::GET, report, &Value::Null))
        .collect();
    let mut slowest = Duration::ZERO;
    while !sent.iter().all(JoinHandle::is_finished) {
        let began = Instant::now();
        let me = world.call(&other, Method::GET, "/api/v1/me", &Value::Null);
        assert_eq!(me.await.0, StatusCode::OK);
        slowest = slowest.max(began.elapsed());
    }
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
    }
    assert_eq!(done + refused, 64);
    assert!(done >= 32, "only {done} were let in");
    assert!(slowest < QUICK, "a getMe took {slowest:?}");
    world.all_given_back().await;
}

/// The bound of a `getMe` while another token floods coffer with reports.
const QUICK: Duration = Duration::from_millis(500);

#[tokio::test]
async fn a_write_waits_for_the_one_before_it_that_waits_14_seconds_for_the_lock() {
    let world = world().await;
    let asker = world.asker().await;
    let groups = "/api/v1/category-groups";
    let _ = world.server.store.take_busiest();
    let lock = world.server.store.begin().await.unwrap();
    let first = world.sent(&asker, Method::POST, groups, &json!({"name": "Home"}));
    eventually(|| world.server.store.take_busiest().writers_in_line > 0).await;
    let second = world.sent(&asker, Method::POST, groups, &json!({"name": "Work"}));
    eventually(|| world.entered(&asker) == 2).await;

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

#[tokio::test]
async fn places_come_back_when_the_client_leaves_and_on_a_panic() {
    let world = world().await;
    let asker = world.asker().await;
    let state = world.server.app_state();
    let request = || asker.request(Method::GET, "/test-report", &Value::Null);

    let endless = router_with_test_report(state.clone(), "/test-report", async || {
        std::future::pending::<()>().await;
    });
    // Not under `/api`, so it is the session's to ask for.
    let cookie = world.server.sessions.create(world.alice.member);
    let cookie = format!("{COOKIE_NAME}={}", cookie.await.unwrap().expose_secret());
    let with_session = |mut request: Request<Body>| {
        let cookie = cookie.parse().unwrap();
        request.headers_mut().insert(header::COOKIE, cookie);
        request
    };
    let free = world.server.places.free_reports();
    let open = tokio::spawn(answer(endless, with_session(request())));
    eventually(|| world.server.places.free_reports() == free - 1).await;
    assert_eq!(world.server.places.credentials(), 1);
    open.abort();
    world.all_given_back().await;

    let panics = router_with_test_report(state, "/test-report", async || -> StatusCode {
        panic_with_marker()
    });
    let (status, _) = answer(panics, with_session(request())).await;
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
async fn a_stranger_has_no_record() {
    let world = world().await;
    let mut asker = world.asker().await;
    let tokens = &world.server.agent_tokens;
    tokens.revoke(&world.alice, asker.id).await.unwrap();
    let lock = world.server.store.begin().await.unwrap();
    for _ in 0..40 {
        let refused = world.call(&asker, Method::GET, "/api/v1/forecast", &Value::Null);
        assert_eq!(refused.await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(world.server.places.credentials(), 0);
    }
    drop(lock);
    asker = world.asker().await;
    assert_eq!(world.entered(&asker), 0, "nothing of it runs");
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
    let rule = json!({"match_kind": "contains", "pattern": "SHOP", "category": category});
    let rule = made("/api/v1/rules", rule).await;

    let begun = event_signal("a rule asks for a place to work in", "rule", &rule);
    let _ = world.server.store.take_busiest();
    let lock = world.server.store.begin().await.unwrap();
    let uri = format!("/api/v1/rules/{rule}/apply");
    let sent = world.sent(&asker, Method::POST, &uri, &Value::Null);
    tokio::time::timeout(WAIT, begun.notified()).await.unwrap();
    // The run is in its own task by the time it waits in line to write.
    eventually(|| world.server.store.take_busiest().writers_in_line > 0).await;
    sent.abort();
    assert!(sent.await.unwrap_err().is_cancelled());
    assert_eq!(world.entered(&asker), 1, "the rule still runs");
    drop(lock);
    world.all_given_back().await;
}
