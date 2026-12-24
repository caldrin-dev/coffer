//! The number that moves with every write: what moves it, what may leave it, and that it goes
//! with its transaction.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::money::Currency;
use coffer_domain::plan::CurrencyThresholds;
use coffer_domain::time::IanaZone;
use coffer_store::{Quiet, Store, StoreTx};
use tempfile::TempDir;

async fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    (dir, store)
}

async fn number(store: &Store) -> i64 {
    store.household_changes().await.unwrap().number
}

async fn write(tx: &mut StoreTx, minor_units: i64) {
    let thresholds = CurrencyThresholds {
        auto_cover_minor: Some(minor_units),
    };
    tx.put_thresholds(Currency::parse("USD").unwrap(), &thresholds)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_transaction_that_changed_a_row_moves_it_once() {
    let (_dir, store) = open().await;
    let before = number(&store).await;

    let mut tx = store.begin().await.unwrap();
    write(&mut tx, 1).await;
    write(&mut tx, 2).await;
    tx.commit().await.unwrap();

    assert_eq!(number(&store).await, before + 1);
}

#[tokio::test]
async fn a_transaction_that_changed_nothing_or_was_dropped_leaves_it() {
    let (_dir, store) = open().await;
    let before = number(&store).await;

    store.begin().await.unwrap().commit().await.unwrap();
    let mut read = store.begin_read().await.unwrap();
    read.thresholds().await.unwrap();
    read.commit().await.unwrap();
    let mut dropped = store.begin().await.unwrap();
    write(&mut dropped, 1).await;
    drop(dropped);

    // Waits for the dropped one to be rolled back.
    store.begin().await.unwrap().commit().await.unwrap();
    assert_eq!(number(&store).await, before);
}

#[tokio::test]
async fn a_write_that_says_why_leaves_it_and_the_next_on_its_connection_moves_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open_with_one_connection_for_tests(&path)
        .await
        .unwrap();
    let before = number(&store).await;

    let mut tx = store.begin().await.unwrap();
    write(&mut tx, 1).await;
    tx.commit_quietly(Quiet::LastUse).await.unwrap();
    assert_eq!(number(&store).await, before);
    assert!(!store.thresholds().await.unwrap().is_empty(), "it is kept");

    let mut tx = store.begin().await.unwrap();
    write(&mut tx, 2).await;
    tx.commit().await.unwrap();
    assert_eq!(number(&store).await, before + 1);
}

/// A command run beside the server writes through a store of its own.
#[tokio::test]
async fn a_write_through_another_store_moves_it() {
    let (dir, store) = open().await;
    let beside = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    let before = number(&store).await;

    let mut tx = beside.begin().await.unwrap();
    write(&mut tx, 1).await;
    tx.commit().await.unwrap();

    assert_eq!(number(&store).await, before + 1);
}

#[tokio::test]
async fn a_change_fails_rather_than_go_uncounted() {
    let (_dir, store) = open().await;
    store
        .execute_unchecked_for_tests("DELETE FROM household_changes WHERE id = ?", "1")
        .await
        .unwrap();

    let mut tx = store.begin().await.unwrap();
    write(&mut tx, 1).await;
    assert!(tx.commit().await.is_err());

    assert!(store.thresholds().await.unwrap().is_empty());
    assert!(store.household_changes().await.is_err());
}

#[tokio::test]
async fn the_households_zone_is_read_with_it() {
    let (_dir, store) = open().await;
    assert_eq!(store.household_changes().await.unwrap().timezone, None);

    let zone = IanaZone::parse("Asia/Tokyo").unwrap();
    let mut tx = store.begin().await.unwrap();
    let today = jiff::civil::date(2027, 1, 15);
    tx.set_household_zone(Some(&zone), today).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(
        store.household_changes().await.unwrap().timezone,
        Some(zone)
    );
}
