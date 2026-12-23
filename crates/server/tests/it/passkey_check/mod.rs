//! What outlives a session needs the member's passkey again: a stolen signed-in browser alone
//! can't add a passkey, make a token or a link, or widen what one may do.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

mod asking;
mod binding;
mod flooding;
mod refusals_logged;
mod takeover;

use axum::http::{StatusCode, header};
use coffer_domain::identity::{Actor, Role, Scope, TokenName};
use coffer_domain::ids::{MemberId, PasskeyId};
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenAreas, TokenGrant, WriteArea};
use coffer_server::auth::{Check, NewToken};
use coffer_server::testkit::TestServer;
use coffer_server::testkit::browser::{Browser, Reply, with_admin};
use coffer_store::{AuditFilter, PageRequest};
use jiff::SignedDuration;

type Fields = Vec<(&'static str, &'static str)>;

const TOKEN: &str = "/account/tokens";
const NEW_TOKEN: [(&str, &str); 2] = [("name", "agent"), ("scope", "read")];

/// Alice, an admin signed in with one passkey and holding another, named "laptop"; Bob, a
/// member; and a token of Alice's that may do little.
struct World {
    server: TestServer,
    alice: Browser,
    actor: Actor,
    bob: Browser,
    bob_id: MemberId,
    laptop: PasskeyId,
    first: PasskeyId,
    token: String,
}

async fn world() -> World {
    let (server, mut alice, _) = with_admin().await;
    let actor = actor(&server, &alice).await;
    let mut laptop = server.authenticator();
    let added = alice.add_passkey(&mut laptop, "laptop").await;
    assert_eq!(added.status, StatusCode::OK, "a passkey is added");
    let passkeys = server.store.list_passkeys(actor.member).await.unwrap();
    let id = |laptop: bool| {
        let found = passkeys
            .iter()
            .find(|key| (key.label == "laptop") == laptop);
        found.unwrap().id
    };
    let link = server
        .identity
        .create_invite(&actor, Check::AssumedForTests, Role::Member, None)
        .await
        .unwrap();
    let mut bob = Browser::new(&server);
    let mut key = server.authenticator();
    bob.enroll(&mut key, &link, "bob", "Bob").await;
    let bob_id = self::actor(&server, &bob).await.member;
    let new = NewToken {
        name: TokenName::parse("small").unwrap(),
        scope: Scope::Write,
        lifetime: None,
        grants: vec![TokenGrant {
            target: GrantTarget::All,
            level: AccountLevel::Transactions,
        }],
        areas: TokenAreas::only([WriteArea::Review, WriteArea::Plan]),
    };
    let (token, _) = server
        .agent_tokens
        .create(&actor, Check::AssumedForTests, new)
        .await
        .unwrap();
    World {
        laptop: id(true),
        first: id(false),
        token: format!("{TOKEN}/{}", token.id),
        server,
        alice,
        actor,
        bob,
        bob_id,
    }
}

async fn actor(server: &TestServer, browser: &Browser) -> Actor {
    let cookie = browser.cookie.as_deref().unwrap();
    server.sessions.resolve(cookie).await.unwrap()
}

impl World {
    /// Every form that needs the passkey again, the one ending other sessions last.
    fn guarded(&self) -> Vec<(&'static str, String, Fields)> {
        let member = format!("/admin/members/{}", self.bob_id);
        vec![
            ("a token", TOKEN.to_owned(), NEW_TOKEN.to_vec()),
            (
                "wider grants",
                format!("{}/grants", self.token),
                vec![("all", "write")],
            ),
            (
                "wider areas",
                format!("{}/areas", self.token),
                vec![("area_plan", "yes"), ("area_sync", "yes")],
            ),
            (
                "an invite",
                "/admin/invites".to_owned(),
                vec![("role", "member")],
            ),
            ("a re-enroll link", format!("{member}/reenroll"), Vec::new()),
            (
                "an admin",
                format!("{member}/role"),
                vec![("role", "admin")],
            ),
            (
                "a removed passkey",
                format!("/account/passkeys/{}/remove", self.laptop),
                Vec::new(),
            ),
        ]
    }

    /// How much was changed: every change is audited.
    async fn changes(&self) -> usize {
        let page = PageRequest {
            limit: 200,
            ..PageRequest::default()
        };
        let filter = AuditFilter::default();
        let events = self.server.store.list_audit(&filter, &page);
        events.await.unwrap().items.len()
    }

    async fn token_answer(&mut self) -> String {
        answer(&mut self.alice, TOKEN, &NEW_TOKEN).await
    }

    /// Alice's session asks for a token with `answer`, which must be refused.
    async fn token_is_refused(&mut self, answer: &str, what: &str) {
        let before = self.changes().await;
        let refused = send(&mut self.alice, TOKEN, &NEW_TOKEN, answer).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{what}");
        assert_eq!(self.changes().await, before, "{what}: nothing is written");
    }
}

async fn with_csrf<'a>(
    browser: &mut Browser,
    csrf: &'a mut String,
    fields: &[(&'a str, &'a str)],
) -> Vec<(&'a str, &'a str)> {
    *csrf = browser.get("/account").await.csrf();
    let mut all = fields.to_vec();
    all.push(("csrf", csrf));
    all
}

/// The browser's passkey answering a challenge for this form.
async fn answer(browser: &mut Browser, path: &str, fields: &[(&str, &str)]) -> String {
    let mut csrf = String::new();
    let fields = with_csrf(browser, &mut csrf, fields).await;
    browser.answer_for(path, &fields).await.unwrap()
}

/// The form sent with `answer`, as made for this one or for another.
async fn send(browser: &mut Browser, path: &str, fields: &[(&str, &str)], answer: &str) -> Reply {
    let mut csrf = String::new();
    let mut fields = with_csrf(browser, &mut csrf, fields).await;
    fields.push(("passkey_check", answer));
    browser.post_form(path, &fields).await
}

#[tokio::test]
async fn nothing_that_outlives_a_session_is_done_without_the_passkey() {
    let mut world = world().await;
    let before = world.changes().await;
    for (what, path, fields) in world.guarded() {
        let refused = send(&mut world.alice, &path, &fields, "").await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{what}");
        assert!(refused.body.contains("needs your passkey again"), "{what}");
        assert!(refused.body.contains("JavaScript"), "{what}");
    }
    assert_eq!(world.changes().await, before, "nothing is written");
}

#[tokio::test]
async fn each_is_done_with_a_check_made_for_it() {
    let mut world = world().await;
    for (what, path, fields) in world.guarded() {
        let answer = answer(&mut world.alice, &path, &fields).await;
        let before = world.changes().await;
        let done = send(&mut world.alice, &path, &fields, &answer).await;
        assert!(done.status.as_u16() < 400, "{what}: {}", done.status);
        assert!(world.changes().await > before, "{what} is done");
    }
}

/// The check stands in for nothing else: each form still needs its anti-forgery token.
#[tokio::test]
async fn a_good_check_without_the_anti_forgery_token_does_nothing() {
    let mut world = world().await;
    let before = world.changes().await;
    for (what, path, fields) in world.guarded() {
        world.alice.assert_needs_csrf(&path, &fields).await;
        assert_eq!(world.changes().await, before, "{what}: nothing is written");
    }
}

#[tokio::test]
async fn a_check_for_one_action_is_no_good_for_another() {
    let mut world = world().await;
    let forms = world.guarded();
    for (made_for, (what, path, fields)) in forms.iter().zip(forms.iter().skip(1)) {
        let answer = answer(&mut world.alice, &made_for.1, &made_for.2).await;
        let before = world.changes().await;
        let refused = send(&mut world.alice, path, fields, &answer).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{what}");
        assert_eq!(world.changes().await, before, "{what}: nothing is written");
    }
}

#[tokio::test]
async fn a_check_is_for_the_token_as_it_was_asked_for() {
    let mut world = world().await;
    let asked: Fields = vec![("name", "agent"), ("scope", "read"), ("expires_days", "1")];
    let others: [(&str, Fields); 4] = [
        (
            "name",
            vec![("name", "other"), ("scope", "read"), ("expires_days", "1")],
        ),
        (
            "scope",
            vec![
                ("name", "agent"),
                ("scope", "write"),
                ("area_plan", "yes"),
                ("expires_days", "1"),
            ],
        ),
        ("expiry", vec![("name", "agent"), ("scope", "read")]),
        (
            "grants",
            vec![
                ("name", "agent"),
                ("scope", "read"),
                ("expires_days", "1"),
                ("all", "balances"),
            ],
        ),
    ];
    for (what, fields) in others {
        let answer = answer(&mut world.alice, TOKEN, &asked).await;
        let before = world.changes().await;
        let refused = send(&mut world.alice, TOKEN, &fields, &answer).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "another {what}");
        assert_eq!(world.changes().await, before, "another {what}");
    }
}

#[tokio::test]
async fn a_check_works_once_and_for_two_minutes() {
    let mut world = world().await;
    let spent = world.token_answer().await;
    let done = send(&mut world.alice, TOKEN, &NEW_TOKEN, &spent).await;
    assert_eq!(done.status, StatusCode::OK);
    world.token_is_refused(&spent, "replayed").await;

    let late = world.token_answer().await;
    world.server.clock.advance(SignedDuration::from_secs(121));
    world.token_is_refused(&late, "expired").await;
}

#[tokio::test]
async fn a_check_of_another_member_or_session_is_refused() {
    let mut world = world().await;
    let bobs = answer(&mut world.bob, TOKEN, &NEW_TOKEN).await;
    world.token_is_refused(&bobs, "another member's").await;

    let mut elsewhere = Browser::new(&world.server);
    let mut key = world.alice.passkey.clone().unwrap();
    elsewhere.login(&mut key, "alice").await;
    let other = answer(&mut elsewhere, TOKEN, &NEW_TOKEN).await;
    world.token_is_refused(&other, "another session's").await;
}

#[tokio::test]
async fn a_check_ends_with_its_session() {
    let mut world = world().await;
    let mut csrf = String::new();
    let mut fields = with_csrf(&mut world.alice, &mut csrf, &NEW_TOKEN).await;
    let answer = world.alice.answer_for(TOKEN, &fields).await.unwrap();
    fields.push(("passkey_check", &answer));
    let cookie = world.alice.cookie.clone();
    world
        .server
        .sessions
        .logout(cookie.as_deref().unwrap())
        .await
        .unwrap();
    let before = world.changes().await;

    let refused = world.alice.post_form(TOKEN, &fields).await;

    assert_eq!(refused.header(header::LOCATION), "/login");
    assert_eq!(world.changes().await, before);
}

#[tokio::test]
async fn a_check_by_a_passkey_removed_meanwhile_is_refused() {
    let mut world = world().await;
    let answer = world.token_answer().await;
    world
        .server
        .identity
        .remove_passkey(&world.actor, Check::AssumedForTests, world.first)
        .await
        .unwrap();

    world.token_is_refused(&answer, "removed").await;
}

/// Cutting access must be quick, so taking some away asks for nothing.
#[tokio::test]
async fn taking_access_away_needs_no_check() {
    let mut world = world().await;
    let bob = format!("/admin/members/{}/role", world.bob_id);
    world
        .server
        .identity
        .set_role(
            &world.actor,
            Check::AssumedForTests,
            world.bob_id,
            Role::Admin,
        )
        .await
        .unwrap();
    let forms: [(&str, String, Fields); 4] = [
        (
            "grants",
            format!("{}/grants", world.token),
            vec![("all", "balances")],
        ),
        (
            "areas",
            format!("{}/areas", world.token),
            vec![("area_plan", "yes")],
        ),
        ("role", bob, vec![("role", "member")]),
        ("token", format!("{}/revoke", world.token), Vec::new()),
    ];
    for (what, path, fields) in forms {
        let before = world.changes().await;
        let done = send(&mut world.alice, &path, &fields, "").await;
        assert_eq!(done.status, StatusCode::SEE_OTHER, "{what}");
        assert!(world.changes().await > before, "{what} is done");
    }
}
