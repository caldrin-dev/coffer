//! `GET /api/v1/changes`, the tags on the phone app's answers and `304`: what moves the state,
//! which agent tokens may ask for it, and that a refusal stays one. That every operation keeps
//! to it is walked in `areas/state.rs`.

mod held;

use coffer_domain::policy::{AccountLevel, GrantTarget};
use coffer_server::household_state::HouseholdState;
use coffer_server::http::router;
use coffer_server::places::{Limits, Needs};
use coffer_server::testkit::SoftAuthenticator;
use coffer_server::testkit::phone::{APP_VERIFIER, app_code};
use coffer_store::Credential;
use jiff::SignedDuration;

use super::*;
use crate::write_openings::calls_of;

const CHANGES: &str = "/api/v1/changes";
const ACCOUNTS: &str = "/api/v1/accounts";

/// A whole answer.
pub(super) struct Asked {
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    pub(super) body: String,
}

impl Asked {
    pub(super) fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    /// The header `name`, empty without it.
    pub(super) fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().unwrap())
    }

    pub(super) fn tag(&self) -> Option<&str> {
        self.headers.get("etag").map(|tag| tag.to_str().unwrap())
    }
}

/// Asks the real router with the bearer token `by`, with none if it is empty.
pub(super) async fn ask(
    world: &World,
    method: Method,
    uri: &str,
    by: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Asked {
    ask_of(world.server.app(), method, uri, by, headers, body).await
}

async fn ask_of(
    app: axum::Router,
    method: Method,
    uri: &str,
    by: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Asked {
    let mut request = Request::builder().method(method).uri(uri);
    if !by.is_empty() {
        request = request.header(header::AUTHORIZATION, format!("Bearer {by}"));
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let request = request.body(body).unwrap();
    let answer = app.oneshot(request).await.unwrap();
    let (status, headers) = (answer.status(), answer.headers().clone());
    let bytes = answer.into_body().collect().await.unwrap().to_bytes();
    Asked {
        status,
        headers,
        body: String::from_utf8(bytes.to_vec()).unwrap(),
    }
}

async fn read(world: &World, uri: &str, by: &str, headers: &[(&str, &str)]) -> Asked {
    ask(world, Method::GET, uri, by, headers, None).await
}

pub(super) async fn state_of(world: &World, phone: &str) -> String {
    let answer = read(world, CHANGES, phone, &[]).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    let state = answer.json()["state"].as_str().unwrap().to_owned();
    assert_eq!(answer.tag(), Some(format!("W/\"{state}\"").as_str()));
    state
}

/// As `world`, with alice's passkey, to sign the phone app in.
pub(super) async fn world_with_passkey() -> (World, SoftAuthenticator) {
    let (server, fake) = TestServer::with_fake_provider().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let mut auth = server.authenticator();
    let member = auth.enroll(&link, "alice", "Alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(coffer_server::testkit::session_of(member)),
    };
    let world = World {
        server,
        fake,
        alice,
    };
    (world, auth)
}

/// The body that exchanges `code` for a token.
pub(super) fn exchange(code: &str) -> Value {
    json!({"code": code, "verifier": APP_VERIFIER})
}

impl World {
    /// Signs the phone app in as alice, and returns its token.
    pub(super) async fn phone(&self, auth: &mut SoftAuthenticator) -> String {
        let code = app_code(&self.server, auth, "alice").await;
        let uri = "/api/v1/app-sessions";
        let made = ask(self, Method::POST, uri, "", &[], Some(&exchange(&code))).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
        assert_eq!(made.header("cache-control"), "no-store");
        made.json()["token"].as_str().unwrap().to_owned()
    }

    async fn agent(&self, scope: Scope, grants: Vec<TokenGrant>) -> String {
        let (_, token) = self.token(scope, grants).await;
        token.expose_secret().to_owned()
    }
}

#[tokio::test]
async fn the_state_stands_until_something_changes() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let agent = world.agent(Scope::Write, Vec::new()).await;
    let before = state_of(&world, &phone).await;
    let answer = read(&world, CHANGES, &phone, &[]).await;
    assert_eq!(answer.json()["today"], "2027-01-15");

    // Each of these has its use recorded, and the key is reserved and released.
    for _ in 0..3 {
        world.server.clock.advance(SignedDuration::from_mins(2));
        let listed = read(&world, ACCOUNTS, &agent, &[]).await;
        assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
        assert_eq!(state_of(&world, &phone).await, before, "asked again");
    }
    let bad = json!({"name": "", "kind": "savings", "currency": "EUR"});
    let key = [("idempotency-key", "one")];
    let refused = ask(&world, Method::POST, ACCOUNTS, &agent, &key, Some(&bad)).await;
    assert!(refused.status.is_client_error(), "{}", refused.body);
    assert_eq!(state_of(&world, &phone).await, before, "refused");

    let good = json!({"name": "New", "kind": "savings", "currency": "EUR"});
    let key = [("idempotency-key", "two")];
    let made = ask(&world, Method::POST, ACCOUNTS, &agent, &key, Some(&good)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let after = state_of(&world, &phone).await;
    assert_ne!(after, before, "made");
    let replayed = ask(&world, Method::POST, ACCOUNTS, &agent, &key, Some(&good)).await;
    assert_eq!(replayed.body, made.body);
    assert_eq!(state_of(&world, &phone).await, after, "replayed");

    // The app's own write has no tag, and is kept nowhere.
    let made = ask(&world, Method::POST, ACCOUNTS, &phone, &[], Some(&good)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    assert_eq!(made.tag(), None);
    assert_eq!(made.header("cache-control"), "no-store");
}

#[tokio::test]
async fn a_tag_that_still_holds_gets_no_body() {
    let (world, mut auth) = world_with_passkey().await;
    world.account("One").await;
    let phone = world.phone(&mut auth).await;
    let state = state_of(&world, &phone).await;
    let weak = format!("W/\"{state}\"");
    let strong = format!("\"{state}\"");
    let among = format!("\"a, W/\\\", W/\"b\" ,{weak}");

    for uri in [ACCOUNTS, CHANGES] {
        let whole = read(&world, uri, &phone, &[]).await;
        assert_eq!(whole.status, StatusCode::OK);
        assert_eq!(whole.tag(), Some(weak.as_str()));
        assert_eq!(whole.header("cache-control"), "private, no-cache");
        assert_eq!(whole.header("vary"), "authorization");

        for held in [weak.as_str(), &strong, &among] {
            for method in [Method::GET, Method::HEAD] {
                let sent = [("if-none-match", held)];
                let same = ask(&world, method, uri, &phone, &sent, None).await;
                assert_eq!(same.status, StatusCode::NOT_MODIFIED, "{held}");
                assert_eq!(same.body, "");
                assert_eq!(same.tag(), Some(weak.as_str()));
                assert_eq!(same.header("cache-control"), "private, no-cache");
                assert_eq!(same.header("vary"), "authorization");
                assert!(!same.headers.contains_key("content-type"));
            }
        }
        let lines = [("if-none-match", "\"x\""), ("if-none-match", &weak)];
        let same = read(&world, uri, &phone, &lines).await;
        assert_eq!(same.status, StatusCode::NOT_MODIFIED, "on the second line");

        // `*` asks whether there is an answer at all, not whether the one held is current.
        let quoted = format!("\"x{state}\"");
        let inside = format!("\"a,W/{state}\"");
        let cut = format!("W/\"{state}");
        for other in ["*", "", "\"\"", &state, &quoted, &inside, &cut] {
            let sent = [("if-none-match", other)];
            let full = read(&world, uri, &phone, &sent).await;
            assert_eq!(full.status, StatusCode::OK, "{other}");
            assert_eq!(full.body, whole.body);
        }
        let head = ask(&world, Method::HEAD, uri, &phone, &[], None).await;
        assert_eq!((head.status, head.tag()), (StatusCode::OK, whole.tag()));
        assert_eq!(head.body, "");
    }

    // One answer kept from before a change is whole again, whatever `/changes` was told.
    world.account("Two").await;
    let now = state_of(&world, &phone).await;
    let sent = [("if-none-match", weak.as_str())];
    let full = read(&world, ACCOUNTS, &phone, &sent).await;
    assert_eq!(full.status, StatusCode::OK);
    assert_eq!(full.tag(), Some(format!("W/\"{now}\"").as_str()));
}

/// It can read everything already, so its state tells it nothing new.
#[tokio::test]
async fn a_token_that_sees_every_account_may_ask_what_the_state_is() {
    let (world, mut auth) = world_with_passkey().await;
    world.account("One").await;
    let phone = world.phone(&mut auth).await;
    let all = vec![grant(GrantTarget::All, AccountLevel::Transactions)];
    let agents = [
        world.agent(Scope::Read, Vec::new()).await,
        world.agent(Scope::Read, all).await,
    ];
    let ask_all = async || {
        let mut states = vec![state_of(&world, &phone).await];
        for agent in &agents {
            let answer = read(&world, CHANGES, agent, &[]).await;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
            assert_eq!(answer.json()["today"], "2027-01-15");
            states.push(answer.json()["state"].as_str().unwrap().to_owned());
        }
        states
    };
    let before = ask_all().await;
    assert_eq!(ask_all().await, before);
    world.account("Two").await;
    let after = ask_all().await;

    // Each asker's is its own, and each moved.
    let different: std::collections::BTreeSet<_> = before.iter().chain(&after).collect();
    assert_eq!(different.len(), 6);
    // Its own state sent back is no tag: only the app's answers have one.
    let sent = format!("W/\"{}\"", after[1]);
    let again = read(&world, CHANGES, &agents[0], &[("if-none-match", &sent)]).await;
    assert_eq!((again.status, again.tag()), (StatusCode::OK, None));
}

/// A token limited to some accounts, though they are all there are, or to balances on one of
/// them, would learn of what it can't see.
#[tokio::test]
async fn a_token_limited_in_what_it_sees_may_not_ask() {
    let (world, _) = world_with_passkey().await;
    let (one, two) = (world.account("One").await, world.account("Two").await);
    let balances = grant(GrantTarget::All, AccountLevel::Balances);
    let (write, see) = (AccountLevel::Write, AccountLevel::Transactions);
    for grants in [
        vec![balances],
        vec![on(one, see)],
        vec![on(one, write), on(two, write)],
        vec![balances, on(one, write), on(two, write)],
    ] {
        let agent = world.agent(Scope::Write, grants).await;
        let answer = read(&world, CHANGES, &agent, &[]).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN);
        assert_eq!(answer.json()["state"], Value::Null);
    }
}

/// Neither a token that misses an account nor one that sees them all: were it only the first,
/// the headers of its answers would say that something is hidden from it.
#[tokio::test]
async fn an_agent_tokens_answers_have_no_tag() {
    let (world, mut auth) = world_with_passkey().await;
    let one = world.account("One").await;
    world.account("Two").await;
    let phone = world.phone(&mut auth).await;
    let tag = format!("W/\"{}\"", state_of(&world, &phone).await);
    let sent = [("if-none-match", tag.as_str())];
    let all = |level| vec![grant(GrantTarget::All, level)];

    let (yes, no) = (StatusCode::OK, StatusCode::FORBIDDEN);
    for (scope, grants, changes) in [
        (Scope::Admin, Vec::new(), yes),
        (Scope::Read, all(AccountLevel::Transactions), yes),
        (Scope::Read, all(AccountLevel::Balances), no),
        (Scope::Read, vec![on(one, AccountLevel::Transactions)], no),
    ] {
        let agent = world.agent(scope, grants).await;
        for (uri, status) in [
            (CHANGES, changes),
            (ACCOUNTS, StatusCode::OK),
            ("/api/v1/me", StatusCode::OK),
            ("/api/v1/nothing", StatusCode::NOT_FOUND),
        ] {
            for method in [Method::GET, Method::HEAD] {
                let plain = ask(&world, method.clone(), uri, &agent, &[], None).await;
                assert_eq!(plain.status, status, "{uri}");
                // What an answer had before there was a state, and nothing more.
                let mut names: Vec<_> = plain
                    .headers
                    .keys()
                    .map(header::HeaderName::as_str)
                    .collect();
                names.sort_unstable();
                let known = [
                    "content-length",
                    "content-security-policy",
                    "content-type",
                    "referrer-policy",
                    "x-content-type-options",
                ];
                assert_eq!(names, known, "{uri}");
                let with_tag = ask(&world, method, uri, &agent, &sent, None).await;
                assert_eq!(with_tag.status, status, "{uri}");
                assert_eq!(with_tag.headers, plain.headers, "{uri}");
                assert_eq!(with_tag.body, plain.body, "{uri}");
            }
        }
    }
}

#[tokio::test]
async fn a_refusal_stays_one_with_the_right_tag() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let tag = format!("W/\"{}\"", state_of(&world, &phone).await);
    let sent = [("if-none-match", tag.as_str())];
    for uri in [ACCOUNTS, CHANGES] {
        let answer = read(&world, uri, "", &sent).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(answer.tag(), None, "{uri}");
    }
    let missing = format!("/api/v1/transactions/{}", TransactionId::new());
    // Written as an app's token is, and never given to one.
    let other = format!("coffer_app_{}", "x".repeat(43));
    for (uri, by, status) in [
        (ACCOUNTS, &other, StatusCode::UNAUTHORIZED),
        ("/api/v1/me", &phone, StatusCode::FORBIDDEN),
        (&missing, &phone, StatusCode::NOT_FOUND),
        ("/api/v1/transactions?x=1", &phone, StatusCode::BAD_REQUEST),
        ("/api/v1/nothing", &phone, StatusCode::NOT_FOUND),
    ] {
        let answer = read(&world, uri, by, &sent).await;
        assert_eq!(answer.status, status, "{uri}");
        assert_eq!(answer.tag(), None, "{uri}");
        assert_eq!(answer.header("cache-control"), "no-store", "{uri}");
    }
    let ended = "/api/v1/app-sessions/current";
    ask(&world, Method::DELETE, ended, &phone, &[], None).await;
    let answer = read(&world, ACCOUNTS, &phone, &sent).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
}

/// Its token was looked up before the change, so its answer may be of before it: told the state
/// of after it, the app would keep that answer for good.
#[tokio::test]
async fn an_answer_that_waited_for_its_places_has_the_state_from_before() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let current = read(&world, "/api/v1/app-sessions/current", &phone, &[]).await;
    let app = Credential::App(current.json()["id"].as_str().unwrap().parse().unwrap());
    let before = state_of(&world, &phone).await;

    let places = &world.server.places;
    let running = Needs {
        running: true,
        ..Needs::NOTHING
    };
    let mut held = Vec::new();
    for _ in 0..Limits::default().running {
        held.push(places.enter(app).unwrap().hold(running).await.unwrap());
    }
    let change = async {
        while places.entered(app) == held.len() {
            tokio::task::yield_now().await;
        }
        let good = json!({"name": "New", "kind": "savings", "currency": "EUR"});
        let agent = world.agent(Scope::Write, Vec::new()).await;
        let made = ask(&world, Method::POST, ACCOUNTS, &agent, &[], Some(&good)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
        held.clear();
    };
    let (answer, ()) = tokio::join!(read(&world, ACCOUNTS, &phone, &[]), change);
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    assert_eq!(answer.tag(), Some(format!("W/\"{before}\"").as_str()));
    assert_ne!(state_of(&world, &phone).await, before);
}

#[tokio::test]
async fn each_app_session_has_a_state_of_its_own() {
    let (world, mut auth) = world_with_passkey().await;
    let phones = [world.phone(&mut auth).await, world.phone(&mut auth).await];
    let (one, two) = (&phones[0], &phones[1]);
    assert_ne!(state_of(&world, one).await, state_of(&world, two).await);
}

#[tokio::test]
async fn a_restart_moves_the_state() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let before = format!("W/\"{}\"", state_of(&world, &phone).await);
    let mut restarted = world.server.app_state();
    restarted.household_state = std::sync::Arc::new(HouseholdState::new(
        world.server.store.clone(),
        world.server.clock.clone(),
        world.server.config.default_timezone.clone(),
    ));
    let sent = [("if-none-match", before.as_str())];
    let answer = ask_of(router(restarted), Method::GET, CHANGES, &phone, &sent, None).await;
    assert_eq!(answer.status, StatusCode::OK);
    let state = answer.json()["state"].as_str().unwrap().to_owned();
    assert_eq!(answer.tag(), Some(format!("W/\"{state}\"").as_str()));
    assert_ne!(answer.tag(), Some(before.as_str()));
}

/// Midnight passes at each reading of the clock in turn while it is answered. Yesterday's state
/// told after it would have the app show yesterday's figures until it asks again.
#[tokio::test]
async fn a_state_and_its_day_go_together_over_midnight() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let agent = world.agent(Scope::Read, Vec::new()).await;
    let clock = &world.server.clock;
    let midnight: jiff::Timestamp = "2027-01-16T00:00:00Z".parse().unwrap();
    let second = SignedDuration::from_secs(1);
    for (who, by) in [("app", &phone), ("agent", &agent)] {
        let told = |answer: &Asked| {
            assert_eq!(answer.status, StatusCode::OK, "{who}");
            let answer = answer.json();
            (answer["state"].clone(), answer["today"].clone())
        };
        clock.set(midnight - second);
        let before = told(&read(&world, CHANGES, by, &[]).await);
        clock.set(midnight);
        let after = told(&read(&world, CHANGES, by, &[]).await);
        assert_ne!(before.0, after.0, "{who}");
        for readings in 1..=12 {
            clock.set(midnight - second * readings);
            clock.tick_by(second);
            let answer = read(&world, CHANGES, by, &[]).await;
            clock.tick_by(SignedDuration::ZERO);
            let told = told(&answer);
            let at = format!("{who}, midnight at reading {readings}");
            assert!(told == before || told == after, "{at}");
            // One reading comes after what is told: whether the answer gets its tag.
            if clock.now() > midnight {
                assert_eq!(told, after, "{at}");
            }
        }
    }
}

#[tokio::test]
async fn the_households_day_moves_the_state() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let clock = &world.server.clock;
    let at = async |instant: &str| {
        clock.set(instant.parse().unwrap());
        let day = read(&world, CHANGES, &phone, &[]).await.json()["today"].clone();
        (state_of(&world, &phone).await, day)
    };
    let (last, day) = at("2027-01-15T23:59:59Z").await;
    assert_eq!(day, "2027-01-15");
    let (next, day) = at("2027-01-16T00:00:00Z").await;
    assert_eq!(day, "2027-01-16");
    assert_ne!(next, last, "midnight");
    let (back, _) = at("2027-01-15T12:00:00Z").await;
    assert_ne!(back, next, "a clock put right");

    let zone = json!({"timezone": "Pacific/Kiritimati"});
    let uri = "/api/v1/household/settings";
    let set = ask(&world, Method::PATCH, uri, &phone, &[], Some(&zone)).await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    let (before, day) = at("2027-01-15T09:59:59Z").await;
    assert_eq!(day, "2027-01-15");
    let (after, day) = at("2027-01-15T10:00:00Z").await;
    assert_eq!(day, "2027-01-16");
    assert_ne!(before, back, "another zone");
    assert_ne!(after, before, "midnight there");
}

/// A write that doesn't move the state belongs here only if no tagged answer shows what it
/// writes. Each file's count is exact.
#[test]
fn every_quiet_transaction_is_known() {
    let known = [
        // When a token, an app and a session were last used.
        ("auth/agent_tokens.rs", 1),
        ("auth/app_sessions.rs", 1),
        ("auth/sessions.rs", 1),
        // An idempotency key released.
        ("http/idempotency.rs", 1),
    ];
    let known = known.map(|(file, count)| (file.to_owned(), count)).to_vec();
    assert_eq!(calls_of("src", "commit_quietly("), known);
    // Its definition, and an idempotency key reserved.
    let store = [("changes.rs".to_owned(), 1), ("writer.rs".to_owned(), 1)].to_vec();
    assert_eq!(calls_of("../store/src", "commit_quietly("), store);
    // What it ends with is the one way around it, which a read that wrote nothing takes too.
    let around: Vec<_> = calls_of("../store/src", "self.tx.commit()");
    assert_eq!(around, [("changes.rs".to_owned(), 2)].to_vec());
}
