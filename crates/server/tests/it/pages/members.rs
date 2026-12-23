//! Passkeys, members, invites and the tokens an admin sees on the pages.

use super::bearer_status;
use axum::http::{StatusCode, header};
use coffer_domain::identity::{Role, Scope, TokenName};
use coffer_server::auth::AuthError;
use coffer_server::testkit::browser::{Browser, Reply, with_admin};
use secrecy::ExposeSecret as _;
use url::Url;

#[tokio::test]
async fn passkeys_can_be_added_and_removed() {
    let (server, mut admin, _) = with_admin().await;
    let account = admin.get("/account").await;
    let csrf = account.csrf();

    // Add a second passkey through the session-bound ceremony.
    let mut second = server.authenticator();
    let done = admin.add_passkey(&mut second, "second key").await;
    assert_eq!(done.status, StatusCode::OK, "`done` status");

    let listed = admin.get("/account").await;
    assert!(listed.body.contains("second key"));

    // Remove it again; the form carries the passkey id.
    let after_label = Reply {
        body: listed.body[listed.body.find("second key").unwrap()..].to_owned(),
        ..listed
    };
    let id = after_label.between("action=\"/account/passkeys/", "/remove\"");
    let removed = admin
        .submit(
            &format!("/account/passkeys/{id}/remove"),
            &[("csrf", &csrf)],
        )
        .await;
    assert_eq!(removed.status, StatusCode::SEE_OTHER);
    assert!(!admin.get("/account").await.body.contains("second key"));
}

#[tokio::test]
async fn the_last_passkey_has_no_remove_button_and_the_page_suggests_a_second() {
    let (server, mut admin, _) = with_admin().await;
    let alone = admin.get("/account").await;
    assert!(!alone.body.contains("action=\"/account/passkeys/"));
    assert!(alone.body.contains("This is your only passkey."));
    assert!(alone.body.contains("re-enroll link from another admin"));
    assert!(alone.body.contains("the machine coffer runs on"));

    let mut second = server.authenticator();
    admin.add_passkey(&mut second, "second key").await;
    let both = admin.get("/account").await;
    let buttons = both.body.matches("action=\"/account/passkeys/").count();
    assert_eq!(buttons, 2, "each can go while the other stays");
    assert!(!both.body.contains("This is your only passkey."));
}

/// The commands on the host recover admins alone, so a member isn't told of them.
#[tokio::test]
async fn a_member_with_one_passkey_is_pointed_to_an_admin() {
    let (server, admin, _) = with_admin().await;
    let alice = admin.cookie.as_deref().unwrap();
    let alice = server.sessions.resolve(alice).await.unwrap();
    let (mut bob, _) = super::admin_grants::enrolled_member(&server, &alice).await;

    let page = bob.get("/account").await;

    assert!(page.body.contains("re-enroll link from an admin"));
    assert!(!page.body.contains("the machine coffer runs on"));
}

#[tokio::test]
async fn adding_a_passkey_says_it_needs_javascript() {
    let (_server, mut admin, _) = with_admin().await;
    let page = admin.get("/account").await;
    let said = page.between("<noscript>", "</noscript>");
    assert!(said.contains("Adding a passkey needs JavaScript"));
}

#[tokio::test]
async fn last_passkey_cannot_be_removed() {
    let (server, mut admin, _) = with_admin().await;
    let account = admin.get("/account").await;
    let member = server.store.list_members().await.unwrap()[0].id;
    let id = server.store.list_passkeys(member).await.unwrap()[0].id;

    let reply = admin
        .submit(
            &format!("/account/passkeys/{id}/remove"),
            &[("csrf", &account.csrf())],
        )
        .await;

    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.body.contains("last passkey"));
    assert!(admin.get("/account").await.body.contains("soft passkey"));
}

#[tokio::test]
async fn members_page_manages_members_and_reenroll_links() {
    let (server, mut admin, _) = with_admin().await;
    let invite = server
        .identity
        .create_invite(
            &server
                .sessions
                .resolve(admin.cookie.as_deref().unwrap())
                .await
                .unwrap(),
            coffer_server::auth::Check::AssumedForTests,
            Role::Member,
            None,
        )
        .await
        .unwrap();
    let mut bob = Browser::new(&server);
    let mut bob_key = server.authenticator();
    assert_eq!(
        bob.enroll(&mut bob_key, &invite, "bob", "Bob").await.status,
        StatusCode::OK
    );

    let members = admin.get("/admin/members").await;
    let csrf = members.csrf();
    let bob_row = Reply {
        body: members.body[members.body.find("class=\"item-title\">bob<").unwrap()..].to_owned(),
        ..members
    };
    let bob_id = bob_row.between("action=\"/admin/members/", "/role\"");

    // A re-enroll link is issued and shown once; its page hides the name
    // fields because the member already exists.
    let issued = admin
        .submit(
            &format!("/admin/members/{bob_id}/reenroll"),
            &[("csrf", &csrf)],
        )
        .await;
    assert_eq!(issued.status, StatusCode::OK, "`issued` status");
    assert_eq!(issued.header(header::CACHE_CONTROL), "no-store");
    let link = Url::parse(&issued.between("id=\"new-link\">", "<")).unwrap();
    let page = Browser::new(&server).get(link.path()).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("name=\"username\""));

    // Promote and disable through the forms; disabling ends bob's session.
    let promoted = admin
        .submit(
            &format!("/admin/members/{bob_id}/role"),
            &[("csrf", &csrf), ("role", "admin")],
        )
        .await;
    assert_eq!(promoted.status, StatusCode::SEE_OTHER);
    assert_eq!(bob.get("/admin/members").await.status, StatusCode::OK);
    let disabled = admin
        .submit(
            &format!("/admin/members/{bob_id}/disable"),
            &[("csrf", &csrf)],
        )
        .await;
    assert_eq!(disabled.status, StatusCode::SEE_OTHER);
    assert_eq!(bob.get("/account").await.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn invites_page_lists_and_revokes_pending_invites() {
    let (_server, mut admin, _) = with_admin().await;
    let page = admin.get("/admin/invites").await;
    let csrf = page.csrf();
    admin
        .submit("/admin/invites", &[("csrf", &csrf), ("role", "member")])
        .await;

    let listed = admin.get("/admin/invites").await;
    let id = listed.between("action=\"/admin/invites/", "/revoke\"");
    let revoked = admin
        .submit(&format!("/admin/invites/{id}/revoke"), &[("csrf", &csrf)])
        .await;

    assert_eq!(revoked.status, StatusCode::SEE_OTHER);
    assert!(!admin.get("/admin/invites").await.body.contains("/revoke\""));
}

#[tokio::test]
async fn signing_in_again_ends_the_previous_session() {
    let (server, mut admin, mut auth) = with_admin().await;
    let old = admin.cookie.clone().unwrap();

    let done = admin.login(&mut auth, "alice").await;

    assert_eq!(done.status, StatusCode::OK, "`done` status");
    let new = admin.cookie.clone().unwrap();
    assert_ne!(old, new);
    assert!(matches!(
        server.sessions.resolve(&old).await,
        Err(AuthError::Unauthenticated)
    ));
    server.sessions.resolve(&new).await.unwrap();
}

#[tokio::test]
async fn admin_sees_and_revokes_member_tokens() {
    let (server, mut admin, _) = with_admin().await;
    let alice = server
        .sessions
        .resolve(admin.cookie.as_deref().unwrap())
        .await
        .unwrap();
    let invite = server
        .identity
        .create_invite(
            &alice,
            coffer_server::auth::Check::AssumedForTests,
            Role::Member,
            None,
        )
        .await
        .unwrap();
    let mut bob = Browser::new(&server);
    let mut bob_key = server.authenticator();
    assert_eq!(
        bob.enroll(&mut bob_key, &invite, "bob", "Bob").await.status,
        StatusCode::OK
    );
    let bob_actor = server
        .sessions
        .resolve(bob.cookie.as_deref().unwrap())
        .await
        .unwrap();
    let (bob_token, bob_secret) = server
        .agent_tokens
        .create(
            &bob_actor,
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name: TokenName::parse("bob-planner").unwrap(),
                scope: Scope::Read,
                lifetime: None,
                grants: Vec::new(),
                areas: coffer_server::testkit::unlimited_areas(Scope::Read),
            },
        )
        .await
        .unwrap();
    let (alice_token, alice_secret) = server
        .agent_tokens
        .create(
            &alice,
            coffer_server::auth::Check::AssumedForTests,
            coffer_server::auth::NewToken {
                name: TokenName::parse("alice-agent").unwrap(),
                scope: Scope::Read,
                lifetime: None,
                grants: Vec::new(),
                areas: coffer_server::testkit::unlimited_areas(Scope::Read),
            },
        )
        .await
        .unwrap();

    // The members page lists every member's tokens, without their secrets.
    let members = admin.get("/admin/members").await;
    assert_eq!(members.status, StatusCode::OK);
    assert!(members.body.contains("bob-planner"));
    assert!(members.body.contains(&bob_token.prefix));
    assert!(!members.body.contains(bob_secret.expose_secret()));
    let revoke_path = format!("/admin/tokens/{}/revoke", bob_token.id);
    assert!(
        members.body.contains(&revoke_path),
        "revoke link missing from the members page"
    );

    // A member may not use it, not even on another member's token.
    let bob_page = bob.get("/account").await;
    let denied = bob
        .submit(
            &format!("/admin/tokens/{}/revoke", alice_token.id),
            &[("csrf", &bob_page.csrf())],
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(
        bearer_status(&mut bob, alice_secret.expose_secret()).await,
        StatusCode::OK
    );

    // Without the anti-forgery token, nothing happens.
    let forged = admin.submit(&revoke_path, &[]).await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert_eq!(
        bearer_status(&mut admin, bob_secret.expose_secret()).await,
        StatusCode::OK
    );

    let revoked = admin
        .submit(&revoke_path, &[("csrf", &members.csrf())])
        .await;
    assert_eq!(revoked.status, StatusCode::SEE_OTHER);
    assert_eq!(revoked.header(header::LOCATION), "/admin/members");
    assert_eq!(
        bearer_status(&mut admin, bob_secret.expose_secret()).await,
        StatusCode::UNAUTHORIZED
    );
    let listed = admin.get("/admin/members").await;
    assert!(!listed.body.contains(&revoke_path));
    assert!(listed.body.contains("revoked"));
}
