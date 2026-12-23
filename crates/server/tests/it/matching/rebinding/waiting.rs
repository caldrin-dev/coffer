//! A transaction kept for what someone entered waits for the record that left it. Another
//! bank account's purchase that looks the same is asked about, and never takes its place.

use coffer_domain::sync::SyncTrigger;
use coffer_store::{ConnectionStatus, ConnectionStatusChange, NewSyncRun};

use super::new_account_id::listed;
use super::*;

fn coffee(id: &str) -> NormalizedTransaction {
    record(id, 5, -2000, "COFFEE CORNER", false)
}

/// Another card of the first connection: one run lists both, one after the other.
async fn listed_beside(fed: &Fed) -> Link {
    let first = &fed.links[0];
    let clock = &fed.world.server.clock;
    advance(&fed.world);
    let mut tx = fed.world.server.store.begin().await.unwrap();
    let run = NewSyncRun {
        connection: first.connection,
        trigger: SyncTrigger::Schedule,
        requested_by: None,
        queued_at: clock.now(),
    };
    let run = tx.insert_sync_run(run).await.unwrap();
    tx.start_sync_run(run.id, clock.now()).await.unwrap();
    tx.commit().await.unwrap();
    listed(&fed.world, first, "acct-1").await;
    advance(&fed.world);
    listed(&fed.world, first, "acct-2").await
}

/// Two cards bound to each other's account, each with the same purchase on the same day, one
/// with a note and a category.
#[tokio::test]
async fn swapped_cards_with_alike_purchases_each_keep_their_own() {
    for one_connection in [true, false] {
        for first in [0, 1] {
            let case = format!("one connection {one_connection}, first bound {first}");
            let mut fed = fed().await;
            let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
            fed.unbind(1).await;
            if one_connection {
                fed.links[1] = listed_beside(&fed).await;
            }
            fed.bind(1, &right).await;
            let shared = fed.links[0].connection == fed.links[1].connection;
            assert_eq!(shared, one_connection, "{case}: the connections");
            fed.tell(0, vec![coffee("a")], &[]).await;
            fed.tell(1, vec![coffee("b")], &[]).await;
            let noted = fed.id_of("a").await;
            note(&fed.world, noted, "mine").await;
            let treats = category(&fed.world, "Treats").await;
            categorize(&fed.world, noted, &[(treats, -2000)]).await;

            fed.unbind(0).await;
            fed.unbind(1).await;
            for provider in [first, 1 - first] {
                let to = [&right, &wrong][provider];
                fed.bind(provider, to).await;
            }

            let (own, other) = (fed.of(&right).await, fed.of(&wrong).await);
            assert_eq!((own.len(), other.len()), (1, 1), "{case}");
            assert_eq!(records(&own[0]), ["a"], "{case}: the note is on another");
            assert_eq!(notes(&own[0]), Some("mine"), "{case}: the note is lost");
            assert_eq!(own[0].splits.len(), 1, "{case}: the category is lost");
            assert!(own[0].splits[0].category == treats, "{case}: the category");
            assert_eq!(records(&other[0]), ["b"], "{case}");
            assert_eq!(notes(&other[0]), None, "{case}: noted too");
            assert!(other[0].splits.is_empty(), "{case}: categorized too");
            assert!(!own.iter().chain(&other).any(flagged), "{case}: asked");
        }
    }
}

/// The same when a sync brings the other card's purchase, not a binding.
#[tokio::test]
async fn a_sync_asks_about_a_purchase_that_waits_for_another_bank_accounts_record() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    fed.tell(0, vec![coffee("a")], &[]).await;
    let noted = fed.id_of("a").await;
    note(&fed.world, noted, "mine").await;
    fed.unbind(0).await;

    fed.tell(1, vec![coffee("b")], &[]).await;

    let there = fed.of(&wrong).await;
    assert_eq!(there.len(), 2, "the other took its place");
    let other = holding(&there, "b");
    assert_eq!(notes(other), None);
    assert_eq!(other.duplicate_candidates, [noted], "nobody is asked");

    assert_eq!(fed.bind(0, &right).await, (0, 1, 0));
    let own = fed.of(&right).await;
    assert_eq!(records(&own[0]), ["a"]);
    assert_eq!(notes(&own[0]), Some("mine"));
    assert!(!fed.all().await.iter().any(flagged), "still asked");
}

/// The same bank account under a new connection: bound before the old one is unbound, its
/// purchase joins the noted one, which then stays with its record.
#[tokio::test]
async fn a_new_connection_bound_before_the_old_is_unbound_takes_the_purchase_over() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.unbind(1).await;
    fed.tell(0, vec![coffee("old")], &[]).await;
    let noted = fed.id_of("old").await;
    note(&fed.world, noted, "mine").await;

    fed.tell(1, vec![coffee("new")], &[]).await;
    fed.bind(1, &wrong).await;
    fed.unbind(0).await;

    let all = fed.of(&wrong).await;
    assert_eq!(all.len(), 1, "twice");
    assert!(all[0].id == noted, "another transaction");
    assert_eq!(records(&all[0]), ["new"]);
    assert_eq!(notes(&all[0]), Some("mine"));
    assert!(!flagged(&all[0]), "asked");
}

/// Nothing brings back what a removed connection reported: the same bank account under a new
/// connection takes the purchase over, with its note.
#[tokio::test]
async fn a_purchase_waits_for_no_record_of_a_removed_connection() {
    let mut fed = fed().await;
    let wrong = fed.wrong.clone();
    fed.unbind(1).await;
    fed.tell(0, vec![coffee("old")], &[]).await;
    let noted = fed.id_of("old").await;
    note(&fed.world, noted, "mine").await;
    fed.unbind(0).await;
    let removed = ConnectionStatusChange {
        status: ConnectionStatus::Removed,
        last_error: None,
        attempted_at: None,
        succeeded_at: None,
        at: fed.world.server.clock.now(),
    };
    let mut tx = fed.world.server.store.begin().await.unwrap();
    let old = fed.links[0].connection;
    tx.update_connection_status(old, removed).await.unwrap();
    tx.commit().await.unwrap();

    fed.tell(1, vec![coffee("new")], &[]).await;
    fed.bind(1, &wrong).await;

    let all = fed.of(&wrong).await;
    assert_eq!(all.len(), 1, "twice");
    assert!(all[0].id == noted, "another transaction");
    assert_eq!(records(&all[0]), ["new"]);
    assert_eq!(notes(&all[0]), Some("mine"));
}
