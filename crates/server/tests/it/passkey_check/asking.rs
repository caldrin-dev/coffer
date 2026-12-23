//! What would be refused is refused when the challenge is asked for, in the words of the
//! action itself, so nobody answers a prompt for nothing and the form stays on the screen.

use axum::http::StatusCode;
use coffer_domain::ids::{AccountId, MemberId, PasskeyId};
use coffer_server::testkit::browser::{Browser, Reply, with_admin};

use super::{Fields, TOKEN, send, world};

/// The form of `path` is refused with `status` when it asks for a challenge, and by the action
/// itself with the same words. Answers those words.
async fn refused(
    browser: &mut Browser,
    path: &str,
    fields: &[(&str, &str)],
    status: StatusCode,
    what: &str,
) -> String {
    let asked = send(browser, path, fields, "ask").await;
    assert_eq!(asked.status, status, "{what}: asked");
    let asked = asked.json();
    assert!(asked.get("check").is_none(), "{what}: no challenge");
    let said = asked["detail"].as_str().or(asked["title"].as_str());
    let said = said.unwrap().to_owned();
    let done = send(browser, path, fields, "").await;
    assert_eq!(done.status, status, "{what}: done");
    assert!(done.body.contains(&said), "{what}: the same words");
    said
}

#[tokio::test]
async fn a_token_that_would_be_refused_gets_no_challenge() {
    let mut world = world().await;
    let unknown = format!("account_{}", AccountId::new());
    let cases: [(&str, Fields); 5] = [
        (
            "writes without an area",
            vec![("name", "agent"), ("scope", "write")],
        ),
        (
            "reads with an area",
            vec![("name", "agent"), ("scope", "read"), ("area_plan", "yes")],
        ),
        (
            "every account at none",
            vec![("name", "agent"), ("scope", "read"), ("all", "none")],
        ),
        ("no name", vec![("name", ""), ("scope", "read")]),
        (
            "expires after no days",
            vec![("name", "agent"), ("scope", "read"), ("expires_days", "0")],
        ),
    ];
    for (what, fields) in cases {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        refused(&mut world.alice, TOKEN, &fields, status, what).await;
    }
    for path in [TOKEN.to_owned(), format!("{}/grants", world.token)] {
        let mut fields = vec![(unknown.as_str(), "balances")];
        if path == TOKEN {
            fields.extend([("name", "agent"), ("scope", "read")]);
        }
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        let said = refused(&mut world.alice, &path, &fields, status, "unknown account").await;
        assert_eq!(said, "a granted account does not exist");
    }
    let above = [("name", "agent"), ("scope", "admin"), ("area_plan", "yes")];
    let status = StatusCode::FORBIDDEN;
    refused(&mut world.bob, TOKEN, &above, status, "above the role").await;
}

#[tokio::test]
async fn the_only_passkey_gets_no_challenge() {
    let (server, mut alice, _) = with_admin().await;
    let member = server.store.list_members().await.unwrap()[0].id;
    let only = server.store.list_passkeys(member).await.unwrap()[0].id;
    let path = format!("/account/passkeys/{only}/remove");

    let said = refused(&mut alice, &path, &[], StatusCode::CONFLICT, "the last").await;

    assert_eq!(said, "you cannot remove your last passkey");
}

/// A passkey of someone else's is told apart from none in neither place.
#[tokio::test]
async fn a_passkey_already_gone_gets_no_challenge() {
    let mut world = world().await;
    let gone = format!("/account/passkeys/{}/remove", PasskeyId::new());
    let not_hers = {
        let bobs = world.server.store.list_passkeys(world.bob_id).await;
        format!("/account/passkeys/{}/remove", bobs.unwrap()[0].id)
    };
    let status = StatusCode::NOT_FOUND;
    let first = refused(&mut world.alice, &gone, &[], status, "gone").await;
    let second = refused(&mut world.alice, &not_hers, &[], status, "Bob's").await;
    assert_eq!(first, second);
}

#[tokio::test]
async fn a_member_who_cannot_be_changed_gets_no_challenge() {
    let mut world = world().await;
    let alone = format!("/admin/members/{}/role", world.actor.member);
    let demoted: Fields = vec![("role", "member")];
    let status = StatusCode::CONFLICT;
    refused(&mut world.alice, &alone, &demoted, status, "last admin").await;

    let missing = MemberId::new();
    let status = StatusCode::NOT_FOUND;
    let link = format!("/admin/members/{missing}/reenroll");
    refused(&mut world.alice, &link, &[], status, "no such member").await;
    let role = format!("/admin/members/{missing}/role");
    let admin = [("role", "admin")];
    refused(&mut world.alice, &role, &admin, status, "no such member").await;

    let link = format!("/admin/members/{}/reenroll", world.bob_id);
    let status = StatusCode::FORBIDDEN;
    refused(&mut world.bob, &link, &[], status, "not an admin").await;
    let identity = &world.server.identity;
    let disabled = identity.disable_member(&world.actor, world.bob_id).await;
    disabled.unwrap();
    let status = StatusCode::FORBIDDEN;
    refused(&mut world.alice, &link, &[], status, "disabled").await;
}

/// Refused before anything else is said, with or without a check asked for.
#[tokio::test]
async fn a_challenge_needs_the_anti_forgery_token() {
    let mut world = world().await;
    for (what, path, mut fields) in world.guarded() {
        fields.push(("passkey_check", "ask"));
        let asked: Reply = world.alice.post_form(&path, &fields).await;
        assert_eq!(asked.status, StatusCode::FORBIDDEN, "{what}");
        let said = asked.json();
        let said = said["detail"].as_str().unwrap();
        assert!(said.contains("could not be verified"), "{what}");
    }
}
