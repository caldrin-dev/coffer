//! A request held open while its session is ended: it was let in, and must not write.

use super::{audit, label, session, username, with_admin, with_bob};
use axum::http::{Method, StatusCode, header};
use coffer_domain::accounts::ConnectionLabel;
use coffer_domain::identity::{Actor, ColorScheme, Role, Scope, ThemeName};
use coffer_domain::ids::{AgentTokenId, InviteId, MemberId};
use coffer_domain::policy::TokenAreas;
use coffer_domain::sync::SyncTrigger;
use coffer_domain::time::Clock as _;
use coffer_server::auth::AuthError;
use coffer_server::ledger::LedgerError;
use coffer_server::sync::SyncError;
use coffer_server::sync::provider::{ConnectInput, ProviderKind};
use coffer_server::testkit::browser::{Browser, Reply, held_body};
use coffer_server::testkit::{TEST_PUBLIC_URL, TestServer, link_token};
use secrecy::ExposeSecret as _;

/// Ends every session of `member`, as what cuts a lost device off does.
async fn end_sessions(server: &TestServer, member: MemberId) {
    let mut tx = server.store.begin().await.unwrap();
    tx.delete_sessions_for_member(member, None, server.clock.now())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

fn gone<T>(answer: &Result<T, AuthError>) -> bool {
    matches!(answer, Err(AuthError::Unauthenticated))
}

/// Posts a form whose body only ends once every session of alice's has.
async fn post_held(server: &TestServer, browser: &mut Browser, path: &str, form: &str) -> Reply {
    let store = server.store.clone();
    let alice = server.store.list_members().await.unwrap()[0].id;
    let now = server.clock.now();
    let body = held_body(form.to_owned(), async move {
        let mut tx = store.begin().await.unwrap();
        tx.delete_sessions_for_member(alice, None, now)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    });
    let request = browser
        .builder(Method::POST, path)
        .header(header::ORIGIN, TEST_PUBLIC_URL)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .unwrap();
    browser.send(request).await
}

#[tokio::test]
async fn a_form_held_until_the_session_ended_changes_nothing() {
    for (path, form) in [
        ("/account/tokens", "name=kept&scope=read"),
        ("/account/appearance", "theme=&color_scheme=dark"),
        ("/admin/invites", "role=admin"),
        ("/admin/members/{id}/role", "role=member"),
        ("/admin/members/{id}/disable", ""),
        ("/admin/members/{id}/reenroll", ""),
        ("/category-groups", "name=Kept"),
    ] {
        let (server, mut lost, _) = coffer_server::testkit::browser::with_admin().await;
        let alice = server.store.list_members().await.unwrap()[0].id;
        let (_, bob) = with_bob(&server, alice).await;
        let account = lost.get("/account").await;
        let before = audit(&server).await.len();

        let answer = post_held(
            &server,
            &mut lost,
            &path.replace("{id}", &bob.to_string()),
            &format!("csrf={}&{form}", account.csrf()),
        )
        .await;

        assert_eq!(answer.status, StatusCode::SEE_OTHER, "{path}");
        assert_eq!(answer.header(header::LOCATION), "/login", "{path}");
        assert_eq!(audit(&server).await.len(), before, "{path}");
    }
}

/// What a lost device could still do for itself: each asked with a session that has ended.
#[tokio::test]
async fn every_change_to_members_and_credentials_needs_a_live_session() {
    let (server, _, alice) = with_admin().await;
    let (_, bob) = with_bob(&server, alice).await;
    let actor = session(alice, Role::Admin);
    let (ceremony, options) = server.identity.begin_add_passkey(&actor).await.unwrap();
    let credential = server.authenticator().register(options).unwrap();
    let passkey = server.store.list_passkeys(alice).await.unwrap()[0].id;
    end_sessions(&server, alice).await;
    let before = audit(&server).await.len();
    let (identity, tokens) = (&server.identity, &server.agent_tokens);

    let refused = [
        (
            "add a passkey",
            gone(
                &identity
                    .finish_add_passkey(&actor, ceremony, label("kept"), credential)
                    .await,
            ),
        ),
        (
            "remove a passkey",
            gone(&identity.remove_passkey(&actor, passkey).await),
        ),
        (
            "invite",
            gone(&identity.create_invite(&actor, Role::Admin, None).await),
        ),
        (
            "issue a re-enroll link",
            gone(&identity.create_reenroll(&actor, bob).await),
        ),
        (
            "revoke an invite",
            gone(&identity.revoke_invite(&actor, InviteId::new()).await),
        ),
        (
            "change a role",
            gone(&identity.set_role(&actor, bob, Role::Admin).await),
        ),
        (
            "disable a member",
            gone(&identity.disable_member(&actor, bob).await),
        ),
        (
            "create a token",
            gone(
                &tokens
                    .create(
                        &actor,
                        label("kept"),
                        Scope::Read,
                        None,
                        Vec::new(),
                        TokenAreas::NONE,
                    )
                    .await,
            ),
        ),
        (
            "change a token's grants",
            gone(
                &tokens
                    .replace_grants(&actor, AgentTokenId::new(), Vec::new())
                    .await,
            ),
        ),
        (
            "change a token's areas",
            gone(
                &tokens
                    .replace_areas(&actor, AgentTokenId::new(), TokenAreas::Everything)
                    .await,
            ),
        ),
        (
            "change its look",
            gone(
                &server
                    .appearance
                    .set_member(&actor, None, ColorScheme::Dark)
                    .await,
            ),
        ),
        (
            "change the household's look",
            gone(
                &server
                    .appearance
                    .set_household_theme(&actor, ThemeName::parse("mochi").unwrap())
                    .await,
            ),
        ),
    ];

    for (what, refused) in refused {
        assert!(refused, "{what}");
    }
    assert_eq!(audit(&server).await.len(), before, "nothing was changed");
}

#[tokio::test]
async fn a_held_revocation_of_a_token_leaves_it_working() {
    let (server, _, alice) = with_admin().await;
    let actor = session(alice, Role::Admin);
    let (record, token) = server
        .agent_tokens
        .create(
            &actor,
            label("agent"),
            Scope::Read,
            None,
            Vec::new(),
            TokenAreas::NONE,
        )
        .await
        .unwrap();
    end_sessions(&server, alice).await;

    assert!(gone(&server.agent_tokens.revoke(&actor, record.id).await));

    let agent = server.agent_tokens.resolve(token.expose_secret()).await;
    assert!(agent.is_ok());
}

/// The lost device asks to remove a passkey; before that is done the owner cuts it off from
/// another browser, which must stay signed in.
#[tokio::test]
async fn a_held_removal_leaves_the_owners_session() {
    let (server, mut phone, alice) = with_admin().await;
    let kept = session(alice, Role::Admin);
    let (ceremony, options) = server.identity.begin_add_passkey(&kept).await.unwrap();
    let credential = server.authenticator().register(options).unwrap();
    let laptops = server
        .identity
        .finish_add_passkey(&kept, ceremony, label("laptop"), credential)
        .await
        .unwrap();
    let (_, on_phone) = phone.login_with_session("alice").await;
    let lost: Actor = server
        .sessions
        .resolve(on_phone.expose_secret())
        .await
        .unwrap();
    let phones = server
        .store
        .list_passkeys(alice)
        .await
        .unwrap()
        .into_iter()
        .find(|passkey| passkey.id != laptops)
        .unwrap()
        .id;
    server.identity.remove_passkey(&kept, phones).await.unwrap();

    assert!(gone(&server.identity.remove_passkey(&lost, laptops).await));

    let own = server
        .access
        .current(&kept, server.clock.now())
        .await
        .unwrap();
    assert_eq!(own, kept, "the owner is still signed in");
    assert_eq!(server.store.list_passkeys(alice).await.unwrap().len(), 1);
}

#[tokio::test]
async fn connections_and_the_ledger_need_a_live_session_too() {
    let (server, _) = TestServer::with_fake_provider().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let alice = server.authenticator().enroll(&link, "alice", "Alice").await;
    let actor = session(alice, Role::Admin);
    let connection = server
        .seed_connection(ProviderKind::SimpleFin, "Bank", alice, "secret")
        .await;
    end_sessions(&server, alice).await;
    let before = audit(&server).await.len();

    let sync = server
        .sync
        .request_sync(Some(&actor), connection, SyncTrigger::Manual)
        .await;
    let removal = server.sync.remove_connection(&actor, connection).await;
    let created = server
        .sync
        .create_connection(
            &actor,
            ProviderKind::SimpleFin,
            ConnectionLabel::parse("Kept").unwrap(),
            ConnectInput::SimpleFinSetupToken(secrecy::SecretString::from("token")),
            None,
        )
        .await;
    let group = server
        .ledger
        .create_category_group(
            &actor,
            serde_json::from_value(serde_json::json!({"name": "Kept"})).unwrap(),
            None,
        )
        .await;

    let refused = |answer: Option<SyncError>| {
        matches!(
            answer,
            Some(SyncError::Ledger(LedgerError::Auth(
                AuthError::Unauthenticated
            )))
        )
    };
    assert!(refused(sync.err()), "ask for a sync");
    assert!(refused(removal.err()), "remove a connection");
    assert!(refused(created.err()), "add a connection");
    assert!(
        matches!(group, Err(LedgerError::Auth(AuthError::Unauthenticated))),
        "add a category group"
    );
    assert_eq!(audit(&server).await.len(), before, "nothing was changed");
}

/// A role taken away meanwhile: the member could otherwise give it back to themselves.
#[tokio::test]
async fn an_admin_demoted_meanwhile_does_not_act_as_one() {
    let (server, _, alice) = with_admin().await;
    let (_, bob) = with_bob(&server, alice).await;
    let owner = session(alice, Role::Admin);
    server
        .identity
        .set_role(&owner, bob, Role::Admin)
        .await
        .unwrap();
    let held = session(bob, Role::Admin);
    server
        .identity
        .set_role(&owner, bob, Role::Member)
        .await
        .unwrap();

    let answer = server.identity.set_role(&held, bob, Role::Admin).await;

    assert!(matches!(answer, Err(AuthError::Denied(_))));
    let stored = server.store.get_member(bob).await.unwrap();
    assert_eq!(stored.role, Role::Member);
}

/// The two orders a sign-in and a removal can come in, each on its own.
#[tokio::test]
async fn a_sign_in_before_the_removal_is_ended_by_it() {
    let (server, mut phone, alice) = with_admin().await;
    let actor = session(alice, Role::Admin);
    let phones = server.store.list_passkeys(alice).await.unwrap()[0].id;
    add_laptop(&server, &actor).await;
    let (ceremony, options) = server
        .identity
        .begin_login(&username("alice"))
        .await
        .unwrap();
    let assertion = phone.sign(options);
    let signed_in = server
        .identity
        .finish_login(ceremony, assertion)
        .await
        .unwrap();

    server
        .identity
        .remove_passkey(&actor, phones)
        .await
        .unwrap();

    let cookie = signed_in.cookie.expose_secret();
    assert!(gone(&server.sessions.resolve(cookie).await));
}

#[tokio::test]
async fn a_sign_in_finished_after_the_removal_is_refused() {
    let (server, mut phone, alice) = with_admin().await;
    let actor = session(alice, Role::Admin);
    let phones = server.store.list_passkeys(alice).await.unwrap()[0].id;
    add_laptop(&server, &actor).await;
    let (ceremony, options) = server
        .identity
        .begin_login(&username("alice"))
        .await
        .unwrap();
    let assertion = phone.sign(options);
    server
        .identity
        .remove_passkey(&actor, phones)
        .await
        .unwrap();

    let answer = server.identity.finish_login(ceremony, assertion).await;

    assert!(matches!(answer, Err(AuthError::LoginFailed)));
}

async fn add_laptop(server: &TestServer, actor: &Actor) {
    let (ceremony, options) = server.identity.begin_add_passkey(actor).await.unwrap();
    let credential = server.authenticator().register(options).unwrap();
    server
        .identity
        .finish_add_passkey(actor, ceremony, label("laptop"), credential)
        .await
        .unwrap();
}

/// The link is its own proof, so a re-enrollment needs no session and still works.
#[tokio::test]
async fn a_link_is_redeemed_without_a_session() {
    let (server, _, alice) = with_admin().await;
    end_sessions(&server, alice).await;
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

    let answer = server
        .identity
        .finish_enrollment(ceremony, label("new"), credential)
        .await;

    assert!(answer.is_ok());
}
