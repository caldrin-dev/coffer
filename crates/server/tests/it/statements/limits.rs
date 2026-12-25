//! What bounds an import and says who made it: how much of an account and of other cards a file
//! is compared with, a known file sent again, who may import, and what a `Debug` tells.

use coffer_domain::identity::{Actor, AppLabel, Role, Scope, Via};
use coffer_domain::ids::{AgentTokenId, StatementOperationId};
use coffer_domain::policy::{Action, Denied, DenyReason};
use coffer_domain::time::Clock as _;
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{ImportError, ImportRequest, Target};
use coffer_server::testkit::unlimited_areas;
use coffer_store::{AuditFilter, NewAppSession, PageRequest};
use jiff::SignedDuration;
use jiff::civil::date;

use super::guards::{account, conflict};
use super::large::{plant_the_most, rides};
use super::{COFFEE, LAYOUT, REFUND, STORE, counts, file, new_card, service, world};

const CROWDED: &str = "This account already holds too many entries around the days of this file. \
     Export a file of fewer days.";
const ELSEWHERE: &str = "Other cards already hold too many of the entries of this file. \
     Export a file of fewer days.";

#[tokio::test]
async fn a_file_is_compared_with_so_many_entries_and_no_more() {
    let mut world = world().await;
    let card = world.card(&[COFFEE, STORE]).await;
    let into = Target::Account(card);
    let all = file(&[COFFEE, STORE, REFUND]);
    world.imports = service(&world.server).with_most_around(1);
    let refused = world.preview(&all, Some(&into)).await;
    assert_eq!(conflict(refused), CROWDED);
    world.imports = service(&world.server).with_most_around(2);
    let plan = world.preview(&all, Some(&into)).await.unwrap().plan;

    // Entered by hand between the preview and the tap: the import counts again.
    world.enter(card, date(2026, 11, 30), -999).await;
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &plan,
        content: all.as_bytes(),
        into: into.clone(),
    };
    let import = world.imports.import(&world.alice, &LAYOUT, &request).await;
    assert_eq!(conflict(import), CROWDED);
    assert_eq!(world.purchases(card).await.len(), 2);

    // Entries far from its days don't count.
    let next = file(&["2026-12-20,2026-12-21,TAXI,,Bought,8.00,Ada"]);
    assert_eq!(counts(&world.import(&next, &into).await), [1, 0, 0]);
}

/// Each thing that is counted, with the others under the limit.
#[tokio::test]
async fn what_counts_is_the_accounts_whatever_brought_it() {
    let mut world = world().await;
    let text = file(&["2026-11-29,2026-11-30,TAXI,,Bought,8.00,Ada"]);
    // Entered by hand, in an account that no statement has fed.
    let first = account(&world, "USD").await;
    for amount in [-100, -200, -300] {
        world.enter(first, date(2026, 11, 30), amount).await;
    }
    // One purchase of three records.
    let card = world.card(&[STORE]).await;
    let store = world.purchases(card).await[0].id;
    for amount in ["14.40", "15.00"] {
        let tipped = file(&[&STORE.replace("12.00", amount)]);
        world.import(&tipped, &Target::Account(card)).await;
        let mut two = world.purchases(card).await;
        two.retain(|one| one.id != store);
        world.merge(store, two[0].id).await;
    }
    assert_eq!(world.purchases(card).await.len(), 1);
    // The same two lines on each of two other cards.
    let twice = file(&[COFFEE, COFFEE]);
    for more in [REFUND, STORE] {
        world.card(&[COFFEE, COFFEE, more]).await;
    }
    for (case, text, into, there, refusal) in [
        ("by hand", &text, Target::Account(first), 3, CROWDED),
        ("records", &text, Target::Account(card), 3, CROWDED),
        ("other cards", &twice, new_card(), 4, ELSEWHERE),
    ] {
        world.imports = service(&world.server).with_most_around(there - 1);
        let refused = world.preview(text, Some(&into)).await;
        assert_eq!(conflict(refused), refusal, "{case}");
        world.imports = service(&world.server).with_most_around(there);
        let preview = world.preview(text, Some(&into)).await;
        assert!(preview.is_ok(), "{case}");
    }
}

/// As many entries as the limit allows around the days of the longest file, and all its lines
/// that can resemble one of its own do.
#[tokio::test]
async fn the_most_entries_stay_in_the_time_of_a_test() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    plant_the_most(&world, account).await;
    let rides = rides(4_998);
    let mut rows: Vec<_> = rides.iter().map(String::as_str).collect();
    let far = "2025-11-01,2025-11-01,FIRST,,Bought,9.99,Ada";
    rows.push(far);
    rows.push(COFFEE);
    let text = file(&rows);

    // One more than the limit, and nothing else is over it.
    let more = world.enter(account, date(2026, 11, 30), -1).await;
    assert_eq!(conflict(world.preview(&text, Some(&card)).await), CROWDED);
    let ledger = &world.server.ledger;
    let deleted = ledger.delete_transaction(&world.alice, more).await;
    deleted.unwrap();

    let done = world.import(&text, &card).await;
    assert_eq!(counts(&done), [4_999, 1, 0]);
    assert_eq!(done.receipt.to_check, 4_998);
}

#[tokio::test]
async fn a_known_file_sent_again_is_audited() {
    let world = world().await;
    let text = file(&[STORE]);
    let done = world.card(&[STORE]).await;
    let card = Target::Account(done);
    let operation = StatementOperationId::new();
    let again = world.try_import(operation, &text, &card).await;
    let again = again.unwrap();
    assert!(again.known);
    // The same operation writes nothing, so it says nothing.
    let retry = world.try_import(operation, &text, &card).await;
    assert!(retry.unwrap().known);
    let filter = AuditFilter {
        entity_type: Some("statement_import".into()),
        ..AuditFilter::default()
    };
    let page = PageRequest::default();
    let events = world.server.store.list_audit(&filter, &page).await.unwrap();
    let mut actions: Vec<_> = events.items.iter().map(|one| one.action.as_str()).collect();
    actions.sort_unstable();
    assert_eq!(actions, ["statement.import", "statement.import_known"]);
    let id = again.receipt.id.to_string();
    assert!(events.items.iter().all(|one| one.entity_id == id));
}

/// The phone app is where a person shares a statement from.
#[tokio::test]
async fn a_member_imports_from_the_app() {
    let world = world().await;
    let store = &world.server.store;
    let now = world.server.clock.now();
    let mut tx = store.begin().await.unwrap();
    let new = NewAppSession {
        member: world.alice.member,
        label: AppLabel::parse("phone").unwrap(),
        created_at: now,
        waits_until: now.checked_add(SignedDuration::from_mins(1)).unwrap(),
    };
    let session = tx.insert_app_session(new).await.unwrap();
    tx.start_app_session(session, [7; 32], now).await.unwrap();
    tx.commit().await.unwrap();
    let phone = Actor {
        via: Via::App(session),
        ..world.alice
    };

    let text = file(&[STORE]);
    let content = text.as_bytes();
    let preview = world.imports.preview(&phone, &LAYOUT, content, None);
    let plan = preview.await.unwrap().plan;
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &plan,
        content,
        into: new_card(),
    };
    let done = world.imports.import(&phone, &LAYOUT, &request).await;
    assert_eq!(counts(&done.unwrap()), [1, 0, 0]);
}

#[tokio::test]
async fn importing_is_an_action_of_its_own_that_no_agent_has() {
    let world = world().await;
    let agent = Actor {
        member: world.alice.member,
        role: Role::Admin,
        via: Via::Agent {
            token: AgentTokenId::new(),
            scope: Scope::Admin,
            areas: unlimited_areas(Scope::Admin),
        },
    };
    let text = file(&[STORE]);
    let refused = world
        .imports
        .preview(&agent, &LAYOUT, text.as_bytes(), None);
    let Err(ImportError::Sync(SyncError::Denied(denied))) = refused.await else {
        panic!("an agent previews");
    };
    let expected = Denied {
        action: Action::ImportStatements,
        reason: DenyReason::SessionRequired,
    };
    assert_eq!(denied, expected);
}

#[tokio::test]
async fn a_debug_says_nothing_of_a_purchase() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let feed = world.feed(card).await.id;
    let mut tx = world.server.store.begin_read().await.unwrap();
    let days = (date(2026, 11, 1), date(2026, 12, 31));
    let read = tx.statement_purchases(card, feed, days).await.unwrap();
    let said = format!("{read:?}");
    // Its id may be said, and may hold any digits.
    let (before, after) = said.split_once(&read[0].transaction.to_string()).unwrap();
    for secret in ["ACME", "1200", "11-30", "Ada"] {
        let held = before.contains(secret) || after.contains(secret);
        assert!(!held, "a purchase is in a Debug");
    }
}
