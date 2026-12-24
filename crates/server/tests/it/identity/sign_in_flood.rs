//! Anyone who can reach the server can begin a sign-in for any username, as often as they
//! like: a member's prompt stays good all the same, and nobody learns more than before.

use axum::http::StatusCode;
use coffer_server::auth::AuthError;
use coffer_server::testkit::browser::{Browser, Reply, with_admin as browsing_admin};
use coffer_server::testkit::{SoftAuthenticator, TestServer};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{username, with_admin};

/// Sign-ins others begin while a member looks at the prompt.
const FLOOD: usize = 1_000;

async fn begin(browser: &mut Browser, name: &str) -> Reply {
    browser
        .post_json("/auth/login/begin", &json!({ "username": name }))
        .await
}

/// What the member's browser sends once the prompt `begun` is answered.
fn answered(key: &mut SoftAuthenticator, begun: &Reply) -> Value {
    let mut begun = begun.json();
    let options = serde_json::from_value(begun["options"].take()).unwrap();
    json!({ "ceremony": begun["ceremony"], "credential": key.sign(options) })
}

async fn flood(server: &TestServer, name: &str) {
    let mut stranger = Browser::new(server);
    for _ in 0..FLOOD {
        let begun = begin(&mut stranger, name).await;
        assert_eq!(begun.status, StatusCode::OK, "a sign-in begun in the flood");
    }
}

#[tokio::test]
async fn a_prompt_is_good_after_a_thousand_others_for_the_same_username() {
    let (server, _, mut key) = browsing_admin().await;
    let mut member = Browser::new(&server);
    let begun = begin(&mut member, "alice").await;
    assert_eq!(begun.status, StatusCode::OK);

    flood(&server, "alice").await;

    let body = answered(&mut key, &begun);
    let signed_in = member.post_json("/auth/login/finish", &body).await;
    assert_eq!(signed_in.status, StatusCode::OK, "the member's own prompt");
    let again = member.post_json("/auth/login/finish", &body).await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST, "single use");
    assert_eq!(again.json()["code"], "ceremony_expired");
}

/// Sign-ins a flood going on has had answered, for what runs beside it to wait on.
struct Flooding(watch::Receiver<usize>);

impl Flooding {
    /// Returns once the flood has had more answered, so that what runs before this call
    /// and what runs after it both have the flood around them.
    async fn goes_on(&mut self) {
        let from = *self.0.borrow_and_update();
        let more = self.0.wait_for(|answered| *answered >= from + 50).await;
        assert!(more.is_ok(), "the flood goes on");
    }
}

/// Runs `member` while a stranger begins sign-ins for `name` without a pause, in turns with
/// it, until `member` is done.
async fn during_a_flood(server: &TestServer, name: &str, member: impl AsyncFnOnce(Flooding)) {
    let (answered, seen) = watch::channel(0);
    let flood = async {
        let mut stranger = Browser::new(server);
        loop {
            let begun = begin(&mut stranger, name).await;
            assert_eq!(begun.status, StatusCode::OK, "a sign-in begun in the flood");
            answered.send_modify(|count| *count += 1);
        }
    };
    tokio::select! {
        () = flood => {}
        () = member(Flooding(seen)) => {}
    }
}

#[tokio::test]
async fn a_member_begins_and_finishes_a_sign_in_during_a_flood() {
    let (server, _, mut key) = browsing_admin().await;

    during_a_flood(&server, "alice", async |mut flood| {
        let mut member = Browser::new(&server);
        flood.goes_on().await;
        let begun = begin(&mut member, "alice").await;
        flood.goes_on().await;
        let body = answered(&mut key, &begun);
        let signed_in = member.post_json("/auth/login/finish", &body).await;
        assert_eq!(signed_in.status, StatusCode::OK);
    })
    .await;
}

#[tokio::test]
async fn an_unknown_username_is_answered_the_same_during_a_flood() {
    let (server, _, _) = browsing_admin().await;
    let mut stranger = Browser::new(&server);
    let before = begin(&mut stranger, "nobody").await;

    during_a_flood(&server, "alice", async |mut flood| {
        flood.goes_on().await;
        let during = begin(&mut stranger, "nobody").await;
        assert_eq!(during.status, before.status);
        assert_eq!(during.bytes, before.bytes);
    })
    .await;
}

#[tokio::test]
async fn one_answer_sent_twice_at_once_signs_in_once() {
    let (server, mut key, _) = with_admin().await;
    let (ceremony, options) = server
        .identity
        .begin_login(&username("alice"))
        .await
        .unwrap();
    let credential = key.sign(options);

    let (one, other) = tokio::join!(
        server
            .identity
            .finish_login(ceremony.clone(), credential.clone()),
        server.identity.finish_login(ceremony, credential),
    );

    let (won, lost) = if one.is_ok() {
        (one, other)
    } else {
        (other, one)
    };
    won.unwrap();
    let lost = lost.unwrap_err();
    assert!(matches!(lost, AuthError::CeremonyExpired), "{lost:?}");
}
