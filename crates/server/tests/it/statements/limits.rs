//! What bounds an import and says who made it: how much of an account a file is compared with, a
//! known file sent again, who may import, and what a `Debug` tells.

use std::time::Duration;

use coffer_domain::identity::{Actor, Role, Scope, Via};
use coffer_domain::ids::{AgentTokenId, StatementOperationId};
use coffer_domain::policy::{Action, Denied, DenyReason};
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{ChangedLines, ImportError, Target};
use coffer_server::testkit::unlimited_areas;
use coffer_store::{AuditFilter, PageRequest};
use jiff::civil::date;

use super::guards::conflict;
use super::{COFFEE, LAYOUT, REFUND, STORE, counts, file, service, world};

const CROWDED: &str = "This account already holds too many entries around the days of this file. \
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
    let request = coffer_server::sync::statements::ImportRequest {
        operation: StatementOperationId::new(),
        plan: &plan,
        content: all.as_bytes(),
        changed: None,
        picks: &[],
        into: into.clone(),
    };
    let import = world.imports.import(&world.alice, &LAYOUT, &request).await;
    assert_eq!(conflict(import), CROWDED);
    assert_eq!(world.purchases(card).await.len(), 2);

    // Entries far from its days don't count.
    let next = file(&["2026-12-20,2026-12-21,TAXI,,Bought,8.00,Ada"]);
    assert_eq!(counts(&world.import(&next, &into).await), [1, 0, 0, 0]);
}

/// As many entries as the limit allows around the days of the longest file, all changed that
/// can be.
#[tokio::test]
async fn the_most_entries_stay_in_the_time_of_a_test() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    super::large::plant_the_most(&world, &card).await;
    let mut rows = vec!["2026-11-30,2026-11-30,FARE,,Bought,1.00,Ada"; 4_998];
    let far = "2025-11-01,2025-11-01,FIRST,,Bought,9.99,Ada";
    rows.push(far);
    rows.push(COFFEE);
    let text = file(&rows);
    let started = std::time::Instant::now();
    world.preview(&text, Some(&card)).await.unwrap();
    let previewed = started.elapsed();
    let operation = StatementOperationId::new();
    let choice = Some(ChangedLines::Replace);
    let done = world.try_import(operation, &text, choice, &card).await;
    let imported = started.elapsed().saturating_sub(previewed * 2);
    eprintln!("preview {previewed:?}, import {imported:?}");
    assert_eq!(counts(&done.unwrap()), [1, 4_998, 1, 0]);

    // One more than the limit.
    world.enter(account, date(2026, 11, 30), -1).await;
    assert_eq!(conflict(world.preview(&text, Some(&card)).await), CROWDED);
    assert!(previewed < Duration::from_secs(10));
}

#[tokio::test]
async fn a_known_file_sent_again_is_audited() {
    let world = world().await;
    let text = file(&[STORE]);
    let done = world.card(&[STORE]).await;
    let card = Target::Account(done);
    let operation = StatementOperationId::new();
    let again = world.try_import(operation, &text, None, &card).await;
    let again = again.unwrap();
    assert!(again.known);
    // The same operation writes nothing, so it says nothing.
    let retry = world.try_import(operation, &text, None, &card).await;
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

#[tokio::test]
async fn importing_is_an_action_of_its_own_that_needs_a_session() {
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
    assert!(said.contains(&read[0].transaction.to_string()));
    for secret in ["ACME", "1200", "11-30", "Ada"] {
        assert!(!said.contains(secret), "a purchase is in a Debug");
    }
}
