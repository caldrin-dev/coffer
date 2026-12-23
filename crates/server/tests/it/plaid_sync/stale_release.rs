//! A release posted from a page that showed another reason for the hold than the one there
//! is now.

use super::{ACCOUNTS, GET_ACCOUNTS, SYNC, World, accounts_answer, page, record, world};
use axum::http::StatusCode;
use coffer_server::sync::SyncError;
use coffer_server::sync::connections::HELD_AFTER_SYNCS;
use coffer_server::testkit::INJECTED_FAILURE_RECORD_ID;
use coffer_server::testkit::browser::Browser;

const LINE: &str = "acct-checking";

/// The hidden fields of the first form of `body` that posts to `path`.
fn hidden_fields(body: &str, path: &str) -> Vec<(String, String)> {
    let form = body.split(&format!("action=\"{path}\"")).nth(1).unwrap();
    let form = form.split("</form>").next().unwrap();
    let inputs = form.split("<input ").skip(1);
    let attribute = |input: &str, name: &str| {
        let after = input.split(&format!("{name}=\"")).nth(1).unwrap();
        after.split('"').next().unwrap().to_owned()
    };
    inputs
        .map(|input| (attribute(input, "name"), attribute(input, "value")))
        .collect()
}

async fn signed_in(world: &World) -> Browser {
    let mut browser = Browser::new(&world.server);
    let mut passkey = world.server.authenticator();
    let link = world
        .server
        .identity
        .create_invite(
            &world.alice,
            coffer_server::auth::Check::AssumedForTests,
            coffer_domain::identity::Role::Admin,
            None,
        )
        .await
        .unwrap();
    browser.enroll(&mut passkey, &link, "bea", "Bea").await;
    browser
}

/// One of two records fails, and the page says so. Before the form is sent the whole account
/// becomes unreadable, with as many records: passing them would now lose the good one too.
#[tokio::test]
async fn a_release_is_refused_once_the_reason_the_page_showed_has_changed() {
    let world = world().await;
    let checking = world.bound(LINE).await;
    world.server.inject_source_insert_failure().await;
    let delta = [
        record("fine", LINE, "1"),
        record(INJECTED_FAILURE_RECORD_ID, LINE, "2"),
    ];
    world.script.always(
        SYNC,
        StatusCode::OK,
        page(&delta, &[], &[], "cursor-1", false),
    );
    world.syncs(HELD_AFTER_SYNCS).await;
    let mut browser = signed_in(&world).await;
    let shown = browser.get("/connections").await;
    let path = format!("/connections/{}/release-cursor", world.connection);
    let fields = hidden_fields(&shown.body, &path);

    world
        .script
        .always(GET_ACCOUNTS, StatusCode::OK, accounts_answer(&[]));
    world.sync().await;
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let answer = browser.post_form(&path, &fields).await;
    let released = world.provider_account(LINE).await.hold_released;

    world.sync().await;
    world.script.always(GET_ACCOUNTS, StatusCode::OK, ACCOUNTS);
    let lost = world.connection().await.provider_state.is_some()
        && world.transactions(checking).await.is_empty();
    assert!(!lost, "a record that could be stored was passed for good");
    assert!(!released, "the old page released the new refusal");
    assert_eq!(answer.status, StatusCode::CONFLICT);
}

/// One record that can't be stored holds the cursor, on every sync.
async fn held_by_one(world: &World, cursor: &str) {
    world.script.always(
        SYNC,
        StatusCode::OK,
        page(
            &[record(INJECTED_FAILURE_RECORD_ID, LINE, "2")],
            &[],
            &[],
            cursor,
            false,
        ),
    );
    world.syncs(HELD_AFTER_SYNCS).await;
}

/// A second press, or a retry when the first answer got lost, asks for what
/// already waits: it is answered as done, and recorded once.
#[tokio::test]
async fn the_same_release_sent_twice_is_one_release() {
    let world = world().await;
    world.bound(LINE).await;
    world.server.inject_source_insert_failure().await;
    held_by_one(&world, "cursor-1").await;
    let shown = world.held_cursor().await.unwrap().shown;

    let first = world.release_shown(&shown).await.unwrap();
    let second = world.release_shown(&shown).await.unwrap();

    assert_eq!(first, second);
    assert_eq!(world.audits("connection.release_cursor").await.len(), 1);
}

/// The release was carried out and the cursor moved. A later record that
/// can't be stored holds it again, with the same account, count and reason:
/// the old request, sent again, must not give that one up.
#[tokio::test]
async fn a_release_already_carried_out_does_not_cover_the_next_hold() {
    let world = world().await;
    world.bound(LINE).await;
    world.server.inject_source_insert_failure().await;
    held_by_one(&world, "cursor-1").await;
    let shown = world.held_cursor().await.unwrap().shown;
    world.release_shown(&shown).await.unwrap();
    world.sync().await;
    assert_eq!(world.audits("connection.cursor_passed").await.len(), 1);

    let over = world.release_shown(&shown).await;
    assert!(matches!(over, Err(SyncError::Conflict(_))), "nothing held");
    held_by_one(&world, "cursor-2").await;
    let next = world.held_cursor().await.unwrap().shown;
    assert_eq!(
        shown.accounts, next.accounts,
        "only the cursor tells them apart"
    );
    let again = world.release_shown(&shown).await;

    assert!(matches!(again, Err(SyncError::Conflict(_))));
    assert!(!world.provider_account(LINE).await.hold_released);
    world.sync().await;
    assert_eq!(world.audits("connection.cursor_passed").await.len(), 1);
    world.release_shown(&next).await.unwrap();
}

/// The release was withdrawn, since a sync found another reason. The old
/// request, sent again, doesn't agree to the new one.
#[tokio::test]
async fn a_withdrawn_release_sent_again_does_not_cover_the_new_reason() {
    let world = world().await;
    world.bound(LINE).await;
    world.server.inject_source_insert_failure().await;
    held_by_one(&world, "cursor-1").await;
    let shown = world.held_cursor().await.unwrap().shown;
    world.release_shown(&shown).await.unwrap();
    world
        .script
        .always(GET_ACCOUNTS, StatusCode::OK, accounts_answer(&[]));
    world.sync().await;
    assert!(world.held_cursor().await.unwrap().release_withdrawn);

    let again = world.release_shown(&shown).await;

    assert!(matches!(again, Err(SyncError::Conflict(_))));
    assert!(!world.provider_account(LINE).await.hold_released);
    assert_eq!(world.audits("connection.release_cursor").await.len(), 1);
}
