//! Cutting off a lost device: what a member or an admin does about it ends the sessions
//! signed in with it.

use super::{audit, label, session, username, with_admin, with_bob};
use axum::http::StatusCode;
use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::{Role, Scope};
use coffer_domain::ids::{MemberId, PasskeyId};
use coffer_domain::policy::TokenAreas;
use coffer_server::auth::AuthError;
use coffer_server::testkit::browser::Browser;
use coffer_server::testkit::{TestServer, link_token};
use jiff::SignedDuration;
use secrecy::ExposeSecret as _;

async fn is_signed_out(server: &TestServer, cookie: &str) -> bool {
    matches!(
        server.sessions.resolve(cookie).await,
        Err(AuthError::Unauthenticated)
    )
}

/// Registers a second passkey for `member` and returns the id of the first.
async fn with_second_passkey(server: &TestServer, member: MemberId) -> PasskeyId {
    let first = server.store.list_passkeys(member).await.unwrap()[0].id;
    let actor = session(member, Role::Admin);
    let (ceremony, options) = server.identity.begin_add_passkey(&actor).await.unwrap();
    let credential = server.authenticator().register(options).unwrap();
    server
        .identity
        .finish_add_passkey(
            &actor,
            coffer_server::auth::Check::AssumedForTests,
            ceremony,
            label("laptop"),
            credential,
        )
        .await
        .unwrap();
    first
}

/// What each `session.end` entry about `member` says.
async fn ended(server: &TestServer, member: MemberId) -> Vec<AuditChanges> {
    audit(server)
        .await
        .into_iter()
        .filter(|event| event.action == "session.end")
        .inspect(|event| assert!(event.entity_id == member.to_string(), "names the member"))
        .map(|event| event.changes)
        .collect()
}

/// Through the page, as a member does it.
#[tokio::test]
async fn the_browser_that_removes_a_passkey_stays_signed_in() {
    let (server, mut laptop, mut auth) = coffer_server::testkit::browser::with_admin().await;
    let alice = server.store.list_members().await.unwrap()[0].id;
    let (_, bob) = with_bob(&server, alice).await;
    let bobs = server.sessions.create(bob).await.unwrap();
    let removed = with_second_passkey(&server, alice).await;
    let mut phone = Browser::new(&server);
    phone.login(&mut auth, "alice").await;
    assert_eq!(phone.get("/account").await.status, StatusCode::OK);
    let mut tx = server.store.begin().await.unwrap();
    tx.delete_session(coffer_server::testkit::session_of(alice))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let account = laptop.get("/account").await;
    assert!(
        account.body.contains("Agent tokens keep working"),
        "the page says what stays"
    );

    let answer = laptop
        .submit(
            &format!("/account/passkeys/{removed}/remove"),
            &[("csrf", &account.csrf())],
        )
        .await;

    assert_eq!(answer.status, StatusCode::SEE_OTHER);
    assert_eq!(laptop.get("/account").await.status, StatusCode::OK);
    assert_ne!(phone.get("/account").await.status, StatusCode::OK);
    assert!(
        !is_signed_out(&server, bobs.expose_secret()).await,
        "another member's session stays"
    );
    assert_eq!(
        ended(&server, alice).await,
        [AuditChanges::new().set("sessions", 1_i64)],
        "the count alone is audited"
    );
}

/// What cutting a device off leaves working, and where to end it: an admin's links too,
/// which only an admin can have made.
#[tokio::test]
async fn the_pages_say_what_a_lost_device_may_have_left() {
    let (server, mut admin, _) = coffer_server::testkit::browser::with_admin().await;
    let alice = server.store.list_members().await.unwrap()[0].id;
    let (mut phone, bob) = with_bob(&server, alice).await;
    let mut member = Browser::new(&server);
    member.login(&mut phone, "bob").await;
    let link = server
        .identity
        .create_reenroll(
            &session(alice, Role::Admin),
            coffer_server::auth::Check::AssumedForTests,
            bob,
        )
        .await
        .unwrap();

    let account = admin.get("/account").await.body;
    let members_account = member.get("/account").await.body;
    let reenroll = Browser::new(&server).get(link.path()).await.body;

    let links = "invites and re-enroll links you made";
    assert!(account.contains(links), "an admin's account page");
    assert!(
        account.contains(r#"href="/admin/invites""#),
        "says where to revoke them"
    );
    assert!(!members_account.contains(links), "a member has none");
    for (what, said) in [
        ("signs out", "signs you out everywhere else"),
        (
            "passkeys and tokens",
            "other passkeys and your agent tokens",
        ),
        ("links", links),
    ] {
        assert!(reenroll.contains(said), "the re-enroll page: {what}");
    }
}

#[tokio::test]
async fn a_refused_removal_ends_nothing() {
    let (server, mut phone, alice) = with_admin().await;
    let only = server.store.list_passkeys(alice).await.unwrap()[0].id;
    let (_, on_phone) = phone.login_with_session("alice").await;

    let answer = server
        .identity
        .remove_passkey(
            &session(alice, Role::Admin),
            coffer_server::auth::Check::AssumedForTests,
            only,
        )
        .await;

    assert!(matches!(answer, Err(AuthError::LastPasskey)));
    assert!(
        !is_signed_out(&server, on_phone.expose_secret()).await,
        "still signed in"
    );
    assert_eq!(ended(&server, alice).await, []);
}

/// Both orders of a use and the removal must leave the session ended: recording the use
/// never brings it back.
#[tokio::test]
async fn a_session_in_use_while_it_is_ended_stays_ended() {
    let (server, mut phone, alice) = with_admin().await;
    let removed = with_second_passkey(&server, alice).await;
    let (_, on_phone) = phone.login_with_session("alice").await;
    // Past the minute, so each use writes.
    server.clock.advance(SignedDuration::from_hours(1));
    let actor = session(alice, Role::Admin);

    let (_, _, answer, _) = tokio::join!(
        server.sessions.resolve(on_phone.expose_secret()),
        server.sessions.resolve(on_phone.expose_secret()),
        server.identity.remove_passkey(
            &actor,
            coffer_server::auth::Check::AssumedForTests,
            removed
        ),
        server.sessions.resolve(on_phone.expose_secret()),
    );

    answer.unwrap();
    assert!(
        is_signed_out(&server, on_phone.expose_secret()).await,
        "ended for good"
    );
}

/// A sign-in and its session are one change, so a removal comes before both or after both.
#[tokio::test]
async fn a_sign_in_racing_the_removal_leaves_no_session() {
    for _ in 0..5 {
        let (server, mut phone, alice) = with_admin().await;
        let removed = with_second_passkey(&server, alice).await;
        let (ceremony, options) = server
            .identity
            .begin_login(&username("alice"))
            .await
            .unwrap();
        let assertion = phone.sign(options);
        let actor = session(alice, Role::Admin);

        let (signed_in, answer) = tokio::join!(
            server.identity.finish_login(ceremony, assertion),
            server.identity.remove_passkey(
                &actor,
                coffer_server::auth::Check::AssumedForTests,
                removed
            ),
        );

        answer.unwrap();
        match signed_in {
            Ok(signed_in) => assert!(
                is_signed_out(&server, signed_in.cookie.expose_secret()).await,
                "a sign-in that got through first is ended"
            ),
            Err(err) => assert!(
                matches!(err, AuthError::LoginFailed),
                "refused as any other"
            ),
        }
    }
}

/// The operator's link, as a sole admin would use it. The new device is signed in, and
/// agent tokens are left alone.
#[tokio::test]
async fn recovering_an_admin_keeps_the_new_session_and_agent_tokens() {
    let (server, mut lost, alice) = with_admin().await;
    let (_, on_lost) = lost.login_with_session("alice").await;
    let (_, token) = server
        .agent_tokens
        .create(
            &session(alice, Role::Admin),
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name: label("agent"),
                scope: Scope::Read,
                lifetime: None,
                grants: Vec::new(),
                areas: TokenAreas::NONE,
            },
        )
        .await
        .unwrap();
    let mut tx = server.store.begin().await.unwrap();
    tx.delete_session(coffer_server::testkit::session_of(alice))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let link = server
        .identity
        .cli_admin_reenroll(&username("alice"))
        .await
        .unwrap();
    let (ceremony, options) = server
        .identity
        .begin_enrollment(&link_token(&link), None, None)
        .await
        .unwrap();
    let credential = server.authenticator().register(options).unwrap();

    let signed_in = server
        .identity
        .finish_enrollment(ceremony, label("new phone"), credential)
        .await
        .unwrap();

    assert!(
        is_signed_out(&server, on_lost.expose_secret()).await,
        "the lost device"
    );
    assert!(
        !is_signed_out(&server, signed_in.cookie.expose_secret()).await,
        "the new device"
    );
    assert!(
        server
            .agent_tokens
            .resolve(token.expose_secret())
            .await
            .is_ok(),
        "the agent token"
    );
    // The first enrollment's session and the lost device's.
    assert_eq!(
        ended(&server, alice).await,
        [AuditChanges::new().set("sessions", 2_i64)]
    );
}

/// The phone is signed in with the first passkey, which the member removes on a laptop.
#[tokio::test]
async fn removing_a_passkey_ends_the_session_it_signed_in() {
    let (server, mut phone, alice) = with_admin().await;
    let actor = session(alice, Role::Admin);
    let phones = server.store.list_passkeys(alice).await.unwrap()[0].id;
    let mut laptop = server.authenticator();
    let (ceremony, options) = server.identity.begin_add_passkey(&actor).await.unwrap();
    let credential = laptop.register(options).unwrap();
    server
        .identity
        .finish_add_passkey(
            &actor,
            coffer_server::auth::Check::AssumedForTests,
            ceremony,
            label("laptop"),
            credential,
        )
        .await
        .unwrap();
    let (_, on_phone) = phone.login_with_session("alice").await;
    assert!(
        !is_signed_out(&server, on_phone.expose_secret()).await,
        "signed in before"
    );

    server
        .identity
        .remove_passkey(&actor, coffer_server::auth::Check::AssumedForTests, phones)
        .await
        .unwrap();

    assert!(
        is_signed_out(&server, on_phone.expose_secret()).await,
        "the removed passkey's session ends"
    );
}

/// A re-enroll link is for a member who lost every passkey, so whoever holds one is not them.
#[tokio::test]
async fn re_enrolling_ends_the_sessions_from_before() {
    let (server, _, alice) = with_admin().await;
    let (mut lost, bob) = with_bob(&server, alice).await;
    let (_, on_lost) = lost.login_with_session("bob").await;
    let link = server
        .identity
        .create_reenroll(
            &session(alice, Role::Admin),
            coffer_server::auth::Check::AssumedForTests,
            bob,
        )
        .await
        .unwrap();

    let enrolled = server.authenticator().enroll(&link, "bob", "Bob").await;

    assert_eq!(enrolled, bob);
    assert!(
        is_signed_out(&server, on_lost.expose_secret()).await,
        "the lost device's session ends"
    );
}
