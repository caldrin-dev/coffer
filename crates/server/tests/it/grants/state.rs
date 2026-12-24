//! `GET /api/v1/changes`, the tags on answers and `304`: what moves the state, who gets it, and
//! that a refusal stays one. That every operation keeps to it is walked in `areas/state.rs`.

use coffer_domain::policy::{AccountLevel, GrantTarget};
use coffer_server::household_state::HouseholdState;
use coffer_server::testkit::SoftAuthenticator;
use coffer_server::testkit::browser::Browser;
use jiff::SignedDuration;

use super::*;
use crate::write_openings::calls_of;

const CHANGES: &str = "/api/v1/changes";
const ACCOUNTS: &str = "/api/v1/accounts";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
/// The base64url SHA-256 of [`VERIFIER`], as RFC 7636 gives it.
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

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
    ask_of(world.server.app_state(), method, uri, by, headers, body).await
}

async fn ask_of(
    state: coffer_server::http::AppState,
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
    let answer = router(state).oneshot(request).await.unwrap();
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

pub(super) async fn state_of(world: &World, by: &str) -> String {
    let answer = read(world, CHANGES, by, &[]).await;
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

/// The code the sign-in page hands the app once alice's passkey approved it.
pub(super) async fn app_code(sheet: &mut Browser, auth: &mut SoftAuthenticator) -> String {
    let state = "s".repeat(43);
    let address = format!("/app/sign-in?challenge={CHALLENGE}&state={state}&device=Phone");
    let opened = sheet
        .builder(Method::GET, &address)
        .header("X-Coffer-App", "1")
        .body(Body::empty())
        .unwrap();
    let page = sheet.send(opened).await.between("data-app-page=\"", "\"");
    let begin = json!({"page": page, "username": "alice"});
    let begun = sheet.post_json("/auth/app/begin", &begin).await.json();
    let credential = auth.sign(serde_json::from_value(begun["options"].clone()).unwrap());
    let answer = json!({"ceremony": begun["ceremony"], "credential": credential});
    let finished = sheet.post_json("/auth/app/finish", &answer).await.json();
    let back = url::Url::parse(finished["redirect"].as_str().unwrap()).unwrap();
    let code = back.query_pairs().find(|(name, _)| name == "code");
    code.unwrap().1.into_owned()
}

/// The body that exchanges `code` for a token.
pub(super) fn exchange(code: &str) -> Value {
    json!({"code": code, "verifier": VERIFIER})
}

impl World {
    /// Signs the phone app in as alice, and returns its token.
    pub(super) async fn phone(&self, auth: &mut SoftAuthenticator) -> String {
        let code = app_code(&mut Browser::new(&self.server), auth).await;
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
        state_of(&world, &agent).await;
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
    assert_eq!(made.tag(), None);
    assert_eq!(made.header("cache-control"), "no-store");
    let after = state_of(&world, &phone).await;
    assert_ne!(after, before, "made");
    let replayed = ask(&world, Method::POST, ACCOUNTS, &agent, &key, Some(&good)).await;
    assert_eq!(replayed.body, made.body);
    assert_eq!(state_of(&world, &phone).await, after, "replayed");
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

#[tokio::test]
async fn a_token_that_misses_an_account_learns_nothing() {
    let world = world().await;
    let (one, two) = (world.account("One").await, world.account("Two").await);
    let full = world.agent(Scope::Read, Vec::new()).await;
    let state = state_of(&world, &full).await;
    let all = |level| vec![grant(GrantTarget::All, level)];
    let every_one = [one, two].map(|account| on(account, AccountLevel::Transactions));
    let mut one_and_balances = all(AccountLevel::Balances);
    one_and_balances.push(on(one, AccountLevel::Transactions));

    for grants in [
        vec![on(one, AccountLevel::Transactions)],
        all(AccountLevel::Balances),
        one_and_balances,
        // An account made later would be hidden from it.
        every_one.to_vec(),
    ] {
        let limited = world.agent(Scope::Read, grants).await;
        let sent = [("if-none-match", format!("W/\"{state}\""))];
        let sent = sent.each_ref().map(|(name, tag)| (*name, tag.as_str()));
        for uri in [CHANGES, ACCOUNTS] {
            let mut answers = Vec::new();
            for headers in [&[][..], &sent] {
                let answer = read(&world, uri, &limited, headers).await;
                let expected = match uri {
                    CHANGES => StatusCode::FORBIDDEN,
                    _ => StatusCode::OK,
                };
                assert_eq!(answer.status, expected, "{}", answer.body);
                assert_eq!(answer.tag(), None);
                assert_eq!(answer.header("cache-control"), "no-store");
                assert!(!answer.headers.contains_key("vary"));
                answers.push((answer.headers, answer.body));
            }
            assert_eq!(answers[0], answers[1], "the tag it sent shows in nothing");
        }
    }
    let whole = world.agent(Scope::Read, all(AccountLevel::Transactions));
    state_of(&world, &whole.await).await;
}

#[tokio::test]
async fn a_refusal_stays_one_with_the_right_tag() {
    let (world, mut auth) = world_with_passkey().await;
    let phone = world.phone(&mut auth).await;
    let tag = format!("W/\"{}\"", state_of(&world, &phone).await);
    let sent = [("if-none-match", tag.as_str())];
    let missing = format!("/api/v1/transactions/{}", TransactionId::new());
    for (uri, by, status) in [
        (ACCOUNTS, "", StatusCode::UNAUTHORIZED),
        (CHANGES, "", StatusCode::UNAUTHORIZED),
        (ACCOUNTS, "coffer_app_other", StatusCode::UNAUTHORIZED),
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

#[tokio::test]
async fn each_credential_has_a_state_of_its_own() {
    let (world, mut auth) = world_with_passkey().await;
    let phones = [world.phone(&mut auth).await, world.phone(&mut auth).await];
    let agent = world.agent(Scope::Admin, Vec::new()).await;
    let mut states = Vec::new();
    for by in [&phones[0], &phones[1], &agent] {
        states.push(state_of(&world, by).await);
    }
    states.sort();
    states.dedup();
    assert_eq!(states.len(), 3);
}

#[tokio::test]
async fn a_restart_moves_the_state() {
    let world = world().await;
    let agent = world.agent(Scope::Read, Vec::new()).await;
    let before = format!("W/\"{}\"", state_of(&world, &agent).await);
    let mut restarted = world.server.app_state();
    restarted.household_state = std::sync::Arc::new(HouseholdState::new(
        world.server.store.clone(),
        world.server.clock.clone(),
        world.server.config.default_timezone.clone(),
    ));
    let sent = [("if-none-match", before.as_str())];
    let answer = ask_of(restarted, Method::GET, CHANGES, &agent, &sent, None).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_ne!(answer.tag(), Some(before.as_str()));
}

#[tokio::test]
async fn the_households_day_moves_the_state() {
    let world = world().await;
    let agent = world.agent(Scope::Admin, Vec::new()).await;
    let clock = &world.server.clock;
    let at = async |instant: &str| {
        clock.set(instant.parse().unwrap());
        let day = read(&world, CHANGES, &agent, &[]).await.json()["today"].clone();
        (state_of(&world, &agent).await, day)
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
    let set = ask(&world, Method::PATCH, uri, &agent, &[], Some(&zone)).await;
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
        // An idempotency key reserved, and released.
        ("http/idempotency.rs", 2),
    ];
    let known = known.map(|(file, count)| (file.to_owned(), count)).to_vec();
    assert_eq!(calls_of("src", "commit_quietly("), known);
    // Its definition.
    let store = [("changes.rs".to_owned(), 1)].to_vec();
    assert_eq!(calls_of("../store/src", "commit_quietly("), store);
    // What `StoreTx::commit` ends with is the one way around it.
    let around: Vec<_> = calls_of("../store/src", "self.tx.commit()");
    assert_eq!(around, [("changes.rs".to_owned(), 2)].to_vec());
}
