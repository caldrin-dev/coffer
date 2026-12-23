//! One session begins as many checks and registrations as it likes: it only ever loses its
//! own, so a stolen session can't keep the owner from removing a passkey.

use axum::http::StatusCode;
use coffer_server::testkit::browser::Browser;
use serde_json::json;

use super::binding::{begin, finishing, post};
use super::{NEW_TOKEN, TOKEN, World, answer, send, world};

/// More than the server keeps of either kind for everybody together.
const FLOOD: usize = 70;

/// Another session of Alice's begins adding a passkey, again and again: each time a
/// registration and a check.
async fn flood_from_another_session(world: &World) {
    let mut thief = Browser::new(&world.server);
    let mut key = world.alice.passkey.clone().unwrap();
    thief.login(&mut key, "alice").await;
    for _ in 0..FLOOD {
        let begun = post(&mut thief, "/auth/passkeys/begin", &json!({ "label": "x" })).await;
        assert_eq!(begun.status, StatusCode::OK, "it only drops its own");
    }
}

#[tokio::test]
async fn a_flood_leaves_the_check_of_another_session() {
    let mut world = world().await;
    let remove = format!("/account/passkeys/{}/remove", world.laptop);
    let pending = answer(&mut world.alice, &remove, &[]).await;

    flood_from_another_session(&world).await;

    let removed = send(&mut world.alice, &remove, &[], &pending).await;
    assert_eq!(removed.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_flood_leaves_the_registration_of_another_session() {
    let mut world = world().await;
    let begun = begin(&mut world, "new").await;

    flood_from_another_session(&world).await;

    let body = finishing(&begun, "new", &begun.check);
    let added = post(&mut world.alice, "/auth/passkeys/finish", &body).await;
    assert_eq!(added.status, StatusCode::OK);
}

#[tokio::test]
async fn a_flood_leaves_room_for_everybody_else() {
    let mut world = world().await;

    flood_from_another_session(&world).await;

    let begun = post(
        &mut world.bob,
        "/auth/passkeys/begin",
        &json!({ "label": "bob's" }),
    )
    .await;
    assert_eq!(begun.status, StatusCode::OK, "another member's passkey");
    let check = answer(&mut world.alice, TOKEN, &NEW_TOKEN).await;
    let made = send(&mut world.alice, TOKEN, &NEW_TOKEN, &check).await;
    assert_eq!(made.status, StatusCode::OK, "another session's token");
}
