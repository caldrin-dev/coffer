//! What a check is bound to when a passkey is added, what it takes to answer one, and how
//! many a session may have pending.

use axum::http::StatusCode;
use coffer_server::auth::MAX_PER_SESSION;
use coffer_server::testkit::TEST_PUBLIC_URL;
use coffer_server::testkit::browser::{Browser, Reply};
use serde_json::{Value, json};
use webauthn_rs::prelude::{CreationChallengeResponse, RegisterPublicKeyCredential};

use super::{NEW_TOKEN, TOKEN, World, send, with_csrf, world};

/// A passkey the browser was asked to add: the server's challenges, the new credential and the
/// member's answer to the check.
pub(super) struct Begun {
    ceremony: Value,
    credential: RegisterPublicKeyCredential,
    pub(super) check: Value,
}

pub(super) async fn post(browser: &mut Browser, path: &str, body: &Value) -> Reply {
    let csrf = browser.get("/account").await.csrf();
    browser
        .post_json_with(path, Some(TEST_PUBLIC_URL), Some(&csrf), body)
        .await
}

pub(super) async fn begin(world: &mut World, label: &str) -> Begun {
    let body = json!({ "label": label });
    let mut begun = post(&mut world.alice, "/auth/passkeys/begin", &body)
        .await
        .json();
    let options: CreationChallengeResponse =
        serde_json::from_value(begun["options"].take()).unwrap();
    Begun {
        credential: world.server.authenticator().register(options).unwrap(),
        check: world.alice.answer(&begun["check"]),
        ceremony: begun["ceremony"].take(),
    }
}

/// The finishing request of `begun` under `label`, checked by `check`.
pub(super) fn finishing(begun: &Begun, label: &str, check: &Value) -> Value {
    json!({
        "ceremony": begun.ceremony,
        "label": label,
        "credential": begun.credential,
        "check": check,
    })
}

async fn passkeys(world: &World) -> usize {
    let member = world.actor.member;
    world
        .server
        .store
        .list_passkeys(member)
        .await
        .unwrap()
        .len()
}

/// `body` sent by `browser` must be refused with `status`, and add nothing.
async fn refused(
    world: &World,
    browser: &mut Browser,
    body: &Value,
    status: StatusCode,
    what: &str,
) {
    let before = (passkeys(world).await, world.changes().await);
    let answer = post(browser, "/auth/passkeys/finish", body).await;
    assert_eq!(answer.status, status, "{what}");
    let after = (passkeys(world).await, world.changes().await);
    assert_eq!(after, before, "{what}: nothing is written");
}

#[tokio::test]
async fn a_passkey_is_not_added_without_a_check() {
    let mut world = world().await;
    let begun = begin(&mut world, "new").await;
    let body = finishing(&begun, "new", &Value::Null);
    let mut alice = Browser::new(&world.server);
    alice.cookie.clone_from(&world.alice.cookie);

    refused(&world, &mut alice, &body, StatusCode::FORBIDDEN, "none").await;
}

/// Everything else about each request is good, so only the token can be what refuses it.
#[tokio::test]
async fn adding_a_passkey_needs_the_anti_forgery_header() {
    let mut world = world().await;
    let before = passkeys(&world).await;
    for forged in [None, Some("AAAA")] {
        let begun = begin(&mut world, "new").await;
        let requests = [
            ("/auth/passkeys/begin", json!({ "label": "new" })),
            (
                "/auth/passkeys/finish",
                finishing(&begun, "new", &begun.check),
            ),
        ];
        for (path, body) in requests {
            let origin = Some(TEST_PUBLIC_URL);
            let refused = world.alice.post_json_with(path, origin, forged, &body);
            let refused = refused.await;
            assert_eq!(refused.status, StatusCode::FORBIDDEN, "{path}: {forged:?}");
            let detail = refused.json()["detail"].to_string();
            assert!(
                detail.contains("could not be verified"),
                "{path}: {forged:?}"
            );
        }
    }
    assert_eq!(passkeys(&world).await, before, "nothing is added");
}

#[tokio::test]
async fn a_check_adds_only_the_passkey_it_was_made_for() {
    let mut world = world().await;
    let mut alice = Browser::new(&world.server);
    alice.cookie.clone_from(&world.alice.cookie);

    let relabelled = begin(&mut world, "new").await;
    let body = finishing(&relabelled, "other", &relabelled.check);
    refused(
        &world,
        &mut alice,
        &body,
        StatusCode::BAD_REQUEST,
        "another label",
    )
    .await;

    let first = begin(&mut world, "new").await;
    let second = begin(&mut world, "new").await;
    let body = finishing(&second, "new", &first.check);
    refused(
        &world,
        &mut alice,
        &body,
        StatusCode::BAD_REQUEST,
        "another registration",
    )
    .await;

    let here = begin(&mut world, "new").await;
    let mut elsewhere = Browser::new(&world.server);
    let mut key = world.alice.passkey.clone().unwrap();
    elsewhere.login(&mut key, "alice").await;
    let body = finishing(&here, "new", &here.check);
    refused(
        &world,
        &mut elsewhere,
        &body,
        StatusCode::BAD_REQUEST,
        "another session",
    )
    .await;
}

/// The server asks for user verification; an assertion that only shows presence is refused.
#[tokio::test]
async fn a_check_without_user_verification_is_refused() {
    let mut world = world().await;
    let mut csrf = String::new();
    let mut asking = with_csrf(&mut world.alice, &mut csrf, &NEW_TOKEN).await;
    asking.push(("passkey_check", "ask"));
    let mut asked = world.alice.post_form(TOKEN, &asking).await.json();
    let options = &mut asked["check"]["options"]["publicKey"];
    assert_eq!(options["userVerification"], "required");
    options["userVerification"] = "discouraged".into();
    let answer = world.alice.answer(&asked["check"]).to_string();
    let before = world.changes().await;

    let refused = send(&mut world.alice, TOKEN, &NEW_TOKEN, &answer).await;

    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(world.changes().await, before, "nothing is written");
}

#[tokio::test]
async fn one_check_too_many_drops_the_oldest() {
    let mut world = world().await;
    let mut answers = Vec::new();
    for _ in 0..=MAX_PER_SESSION {
        answers.push(world.token_answer().await);
    }

    world.token_is_refused(&answers[0], "the oldest").await;
    for answer in &answers[1..] {
        let done = send(&mut world.alice, TOKEN, &NEW_TOKEN, answer).await;
        assert_eq!(done.status, StatusCode::OK, "one of those kept");
    }
}
