//! The takeover a stolen session allowed: its own passkey added, the owner's removed, which
//! signed the owner out everywhere, and a token kept for later.

use axum::http::StatusCode;
use coffer_server::testkit::TEST_PUBLIC_URL;
use coffer_server::testkit::browser::{Browser, with_admin};
use serde_json::json;
use webauthn_rs::prelude::CreationChallengeResponse;

#[tokio::test]
async fn a_stolen_session_cannot_take_the_member_over() {
    let (server, mut owner, _) = with_admin().await;
    let alice = server.store.list_members().await.unwrap()[0].id;
    let owners = server.store.list_passkeys(alice).await.unwrap()[0].id;
    let mut thief = Browser::new(&server);
    thief.cookie = owner.cookie.clone();
    let csrf = thief.get("/account").await.csrf();
    let origin = Some(TEST_PUBLIC_URL);

    let begun = thief
        .post_json_with(
            "/auth/passkeys/begin",
            origin,
            Some(&csrf),
            &json!({ "label": "thief" }),
        )
        .await
        .json();
    let options: CreationChallengeResponse =
        serde_json::from_value(begun["options"].clone()).unwrap();
    let credential = server.authenticator().register(options).unwrap();
    let added = thief
        .post_json_with(
            "/auth/passkeys/finish",
            origin,
            Some(&csrf),
            &json!({
                "ceremony": begun["ceremony"],
                "label": "thief",
                "credential": credential,
            }),
        )
        .await;
    let removed = thief
        .post_form(
            &format!("/account/passkeys/{owners}/remove"),
            &[("csrf", &csrf)],
        )
        .await;
    let token = thief
        .post_form(
            "/account/tokens",
            &[("csrf", &csrf), ("name", "thief"), ("scope", "read")],
        )
        .await;

    let left = server.store.list_passkeys(alice).await.unwrap();
    let tokens = server.store.list_agent_tokens(Some(alice)).await.unwrap();
    assert_eq!(
        (left.len(), left[0].id == owners, tokens.len()),
        (1, true, 0),
        "the owner's passkey alone, and no token"
    );
    // Nothing was added, so the owner's is the last one, which is refused before any check.
    for (what, answer, status) in [
        ("add", added, StatusCode::FORBIDDEN),
        ("remove", removed, StatusCode::CONFLICT),
        ("token", token, StatusCode::FORBIDDEN),
    ] {
        assert_eq!(answer.status, status, "{what}");
    }
    assert_eq!(owner.get("/account").await.status, StatusCode::OK);
}
