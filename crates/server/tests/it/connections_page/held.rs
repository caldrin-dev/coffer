//! A held sync cursor on the page: what it says, what a release loses, and
//! the form that lets the cursor move on.

use axum::http::{StatusCode, header};
use coffer_domain::identity::Role;
use coffer_domain::ids::{ConnectionId, ProviderAccountId};
use coffer_server::sync::connections::{CURSOR_HELD_TEXT, HELD_AFTER_SYNCS};
use coffer_server::testkit::browser::{Browser, Reply};
use coffer_store::ProviderAccountRecord;

use super::{World, assert_inline_free, world};

const LOSS: &str = "passed for good";

fn release_path(connection: ConnectionId) -> String {
    format!("/connections/{connection}/release-cursor")
}

const FIELDS: [&str; 5] = ["csrf", "cursor", "accounts", "records", "reasons"];

/// What the release form on `page` sends.
fn release_fields(page: &Reply, connection: ConnectionId) -> [(&'static str, String); 5] {
    let form = page.between(
        &format!("action=\"{}\"", release_path(connection)),
        "</form>",
    );
    FIELDS.map(|name| {
        let value = form
            .split_once(&format!("name=\"{name}\" value=\""))
            .and_then(|(_, after)| after.split_once('"'))
            .unwrap()
            .0;
        (name, value.to_owned())
    })
}

/// Sends `fields` as the release form of `connection`.
async fn send(
    browser: &mut Browser,
    connection: ConnectionId,
    fields: &[(&'static str, String)],
) -> Reply {
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    browser.post_form(&release_path(connection), &fields).await
}

impl World {
    /// A provider account of `connection` whose records have held the cursor
    /// for `syncs` syncs.
    async fn held(
        &self,
        connection: ConnectionId,
        name: &str,
        syncs: u32,
    ) -> ProviderAccountRecord {
        let account = self.report(connection, name, "USD", None).await;
        let mut tx = self.server.store.begin().await.unwrap();
        for _ in 0..syncs {
            tx.count_cursor_hold(account.id, 4).await.unwrap();
        }
        tx.commit().await.unwrap();
        account
    }

    async fn release_audits(&self) -> usize {
        self.server
            .store
            .list_audit(
                &coffer_store::AuditFilter::default(),
                &coffer_store::PageRequest::default(),
            )
            .await
            .unwrap()
            .items
            .iter()
            .filter(|event| event.action == "connection.release_cursor")
            .count()
    }
}

#[tokio::test]
async fn a_cursor_that_is_not_held_shows_nothing() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    world
        .held(connection, "Savings", HELD_AFTER_SYNCS - 1)
        .await;

    let page = world.admin.get("/connections").await;

    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains(CURSOR_HELD_TEXT));
    assert!(!page.body.contains(&release_path(connection)));
    assert!(!page.body.contains("Release requested"));
}

#[tokio::test]
async fn a_held_cursor_names_its_accounts_and_says_what_a_release_loses() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    world
        .held(connection, "Broken <b>Savings</b>", HELD_AFTER_SYNCS)
        .await;
    world.held(connection, "Fine", 1).await;

    let page = world.admin.get("/connections").await;

    assert_eq!(page.status, StatusCode::OK);
    assert_inline_free(&page);
    assert!(page.body.contains(CURSOR_HELD_TEXT));
    assert!(
        page.body.contains("Broken &lt;b&gt;Savings&lt;/b&gt;"),
        "the cause is named, escaped"
    );
    let held_part = page.between("held-cursor", "</form>");
    assert!(!held_part.contains("Fine"), "only accounts holding it");
    assert!(page.body.contains(LOSS), "the page says what is lost");
    assert!(
        page.body.contains("only counted as skipped"),
        "and that they are only counted"
    );
    assert!(
        page.body.contains("one by one") && page.body.contains("Those that can be stored"),
        "and that only the ones that still fail are passed"
    );
    assert!(
        page.body.contains("The last fetch held 4 records"),
        "and how many the last fetch held"
    );
    assert!(
        page.body.contains("passed for good untried"),
        "and what happens to a refused account's records"
    );
    assert!(
        page.body
            .contains("goes by how many records fail, not by which"),
        "and that another record may take the place of one shown"
    );
    assert!(
        page.body.contains(r#"name="records" value="4""#),
        "the form carries the count the page showed"
    );
    assert!(
        page.body
            .contains(&format!("action=\"{}\"", release_path(connection)))
    );
}

#[tokio::test]
async fn releasing_asks_for_the_token_and_changes_nothing_without_it() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let page = world.admin.get("/connections").await;
    let fields = release_fields(&page, connection);

    let missing = send(&mut world.admin, connection, &fields[1..]).await;
    let mut other_token = fields.clone();
    other_token[0].1 = "AAAA".to_owned();
    let wrong = send(&mut world.admin, connection, &other_token).await;
    let mut more = fields.to_vec();
    more.push(("all", "yes".to_owned()));
    let forged = send(&mut world.admin, connection, &more).await;

    assert_eq!(missing.status, StatusCode::FORBIDDEN);
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    assert_ne!(forged.status, StatusCode::SEE_OTHER, "unknown fields fail");
    for (at, name) in FIELDS.iter().enumerate().skip(1) {
        let mut unreadable = fields.clone();
        unreadable[at].1 = "everything".to_owned();
        let answer = send(&mut world.admin, connection, &unreadable).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        let mut left_out = fields.to_vec();
        left_out.remove(at);
        let answer = send(&mut world.admin, connection, &left_out).await;
        assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY, "no {name}");
    }
    assert!(!world.provider_account("Savings").await.hold_released);
    assert_eq!(world.release_audits().await, 0);
}

/// What the member saw is what is released: a sync that added an account
/// since the page was loaded makes the release refuse, with nothing changed.
#[tokio::test]
async fn releasing_refuses_when_the_accounts_changed_since_the_page() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    let first = world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let page = world.admin.get("/connections").await;
    assert!(
        page.body.contains(&format!("value=\"{}\"", first.id)),
        "the page posts the accounts it shows"
    );
    world.held(connection, "Newcomer", HELD_AFTER_SYNCS).await;

    let fields = release_fields(&page, connection);
    let refused = send(&mut world.admin, connection, &fields).await;

    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert!(refused.body.contains("role=\"alert\""));
    assert!(!world.provider_account("Savings").await.hold_released);
    assert!(!world.provider_account("Newcomer").await.hold_released);
    assert_eq!(world.release_audits().await, 0);
}

#[tokio::test]
async fn releasing_is_audited_and_waits_for_the_next_sync() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let page = world.admin.get("/connections").await;

    let fields = release_fields(&page, connection);
    let done = send(&mut world.admin, connection, &fields).await;

    assert_eq!(done.status, StatusCode::SEE_OTHER);
    assert_eq!(done.header(header::LOCATION), "/connections");
    assert!(world.provider_account("Savings").await.hold_released);
    assert_eq!(world.release_audits().await, 1);
    let after = world.admin.get("/connections").await;
    assert!(after.body.contains(CURSOR_HELD_TEXT));
    assert!(
        after.body.contains("Release requested")
            && after.body.contains("as soon as no other account blocks it"),
        "the page says when the cursor moves"
    );
    assert!(
        after.body.contains("The last fetch held 4 records"),
        "and how many the request covers"
    );
    assert!(
        !after.body.contains(&release_path(connection)),
        "nothing left to ask for"
    );
}

/// A form from an old tab showed another count: what it asked for is no longer
/// what a release would cover.
#[tokio::test]
async fn a_form_with_an_older_count_is_refused() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let page = world.admin.get("/connections").await;

    let mut fields = release_fields(&page, connection);
    fields[3].1 = "3".to_owned();
    let refused = send(&mut world.admin, connection, &fields).await;

    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert!(!world.provider_account("Savings").await.hold_released);
    assert_eq!(world.release_audits().await, 0);
}

/// A release taken back by a sync leaves the member the decision again, and
/// the page says why it is asked twice.
#[tokio::test]
async fn a_withdrawn_release_says_so_and_can_be_asked_again() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    let held = world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.release_cursor_holds(&[held.id]).await.unwrap();
    tx.withdraw_cursor_release(held.id).await.unwrap();
    tx.commit().await.unwrap();

    let page = world.admin.get("/connections").await;

    assert!(page.body.contains("Your earlier release was withdrawn"));
    assert!(!page.body.contains("Release requested"));
    assert!(page.body.contains(&release_path(connection)));
}

#[tokio::test]
async fn releasing_a_cursor_that_is_not_held_says_so() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    let held = world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let page = world.admin.get("/connections").await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.clear_cursor_hold(held.id).await.unwrap();
    tx.commit().await.unwrap();

    let fields = release_fields(&page, connection);
    let refused = send(&mut world.admin, connection, &fields).await;

    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert!(refused.body.contains("role=\"alert\""));
    assert!(refused.body.contains("not held"));
    assert_eq!(world.release_audits().await, 0);
}

#[tokio::test]
async fn a_member_who_did_not_add_the_connection_cannot_release_it() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let invite = world
        .server
        .identity
        .create_invite(
            &world.alice,
            coffer_server::auth::Check::AssumedForTests,
            Role::Member,
            None,
        )
        .await
        .unwrap();
    let mut bob = Browser::new(&world.server);
    let mut key = world.server.authenticator();
    assert_eq!(
        bob.enroll(&mut key, &invite, "bob", "Bob").await.status,
        StatusCode::OK
    );

    let page = bob.get("/connections").await;
    assert!(
        !page.body.contains(&release_path(connection)),
        "no form for what he may not do"
    );
    let mut fields = release_fields(&world.admin.get("/connections").await, connection);
    fields[0].1 = page.csrf();
    let refused = send(&mut bob, connection, &fields).await;

    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(!world.provider_account("Savings").await.hold_released);
    assert_eq!(world.release_audits().await, 0);
}

/// Two accounts hold it. Each is shown with its own reason and count, and a
/// change of either is refused even when the total stays: the answer shows
/// the hold as it is now, and that can be released.
#[tokio::test]
async fn each_account_is_released_for_the_reason_and_count_it_was_shown_with() {
    for (case, name, error, records) in [
        ("another reason", "Savings", Some("no longer listed"), 4),
        ("a reason where none was", "Checking", Some("not read"), 4),
        ("no reason where one was", "Savings", None, 4),
        ("counts that moved", "Savings", Some("not stored"), 3),
    ] {
        let mut world = world().await;
        let connection = world.seeded(world.alice).await;
        let savings = world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
        let checking = world.held(connection, "Checking", HELD_AFTER_SYNCS).await;
        let mut tx = world.server.store.begin().await.unwrap();
        tx.set_provider_account_error(savings.id, Some("not stored".to_owned()))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let page = world.admin.get("/connections").await;
        assert!(page.body.contains("Savings: 4 records. not stored"));
        assert!(page.body.contains("Checking: 4 records</li>"));

        let changed = world.provider_account(name).await;
        let mut tx = world.server.store.begin().await.unwrap();
        tx.set_provider_account_error(changed.id, error.map(str::to_owned))
            .await
            .unwrap();
        tx.count_cursor_hold(changed.id, records).await.unwrap();
        // What one account has less, the other has more: the total stays.
        let other = if changed.id == savings.id {
            checking.id
        } else {
            savings.id
        };
        tx.count_cursor_hold(other, 8 - records).await.unwrap();
        tx.commit().await.unwrap();
        let fields = release_fields(&page, connection);
        let refused = send(&mut world.admin, connection, &fields).await;

        assert_eq!(refused.status, StatusCode::CONFLICT, "{case}");
        assert!(!world.provider_account("Savings").await.hold_released);
        assert!(!world.provider_account("Checking").await.hold_released);
        assert_eq!(world.release_audits().await, 0, "{case}");

        let now = release_fields(&refused, connection);
        let released = send(&mut world.admin, connection, &now).await;
        assert_eq!(released.status, StatusCode::SEE_OTHER, "{case}");
        assert_eq!(world.release_audits().await, 1, "{case}");
    }
}

/// An account of a connection it doesn't show, or one that doesn't exist:
/// naming either gets the same answer.
#[tokio::test]
async fn naming_an_account_elsewhere_is_answered_like_naming_none() {
    let mut world = world().await;
    let connection = world.seeded(world.alice).await;
    world.held(connection, "Savings", HELD_AFTER_SYNCS).await;
    let elsewhere = world.seeded(world.alice).await;
    let other = world.held(elsewhere, "Other", HELD_AFTER_SYNCS).await;
    let page = world.admin.get("/connections").await;

    let mut fields = release_fields(&page, connection);
    fields[2].1 = other.id.to_string();
    let real = send(&mut world.admin, connection, &fields).await;
    fields[2].1 = ProviderAccountId::new().to_string();
    let unknown = send(&mut world.admin, connection, &fields).await;

    assert_eq!(real.status, StatusCode::CONFLICT);
    assert_eq!(unknown.status, StatusCode::CONFLICT);
    let alert = |reply: &Reply| reply.between("role=\"alert\"", "</");
    assert_eq!(alert(&real), alert(&unknown));
    assert!(!world.provider_account("Savings").await.hold_released);
    assert!(!world.provider_account("Other").await.hold_released);
    assert_eq!(world.release_audits().await, 0);
}
