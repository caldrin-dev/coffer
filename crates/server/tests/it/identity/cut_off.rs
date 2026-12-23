//! Cutting off a lost device: what a member or an admin does about it ends the sessions
//! signed in with it.

use super::{label, session, with_admin, with_bob};
use coffer_domain::identity::Role;
use coffer_server::auth::AuthError;
use coffer_server::testkit::TestServer;
use secrecy::ExposeSecret as _;

async fn is_signed_out(server: &TestServer, cookie: &str) -> bool {
    matches!(
        server.sessions.resolve(cookie).await,
        Err(AuthError::Unauthenticated)
    )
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
        .finish_add_passkey(&actor, ceremony, label("laptop"), credential)
        .await
        .unwrap();
    let (_, on_phone) = phone.login_with_session("alice").await;
    assert!(
        !is_signed_out(&server, on_phone.expose_secret()).await,
        "signed in before"
    );

    server
        .identity
        .remove_passkey(&actor, phones)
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
        .create_reenroll(&session(alice, Role::Admin), bob)
        .await
        .unwrap();

    let enrolled = server.authenticator().enroll(&link, "bob", "Bob").await;

    assert_eq!(enrolled, bob);
    assert!(
        is_signed_out(&server, on_lost.expose_secret()).await,
        "the lost device's session ends"
    );
}
