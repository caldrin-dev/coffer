//! The count of a change and its commit are one: whichever way it ends, both hold or neither.

use coffer_domain::money::Currency;
use coffer_domain::plan::CurrencyThresholds;

use super::*;

/// The number of changes, and how many rows [`write`] left.
pub(super) async fn standing(world: &World) -> (i64, usize) {
    let number = world.store.household_changes().await.unwrap().number;
    (number, world.store.thresholds().await.unwrap().len())
}

async fn write(tx: &mut StoreTx) {
    let thresholds = CurrencyThresholds {
        auto_cover_minor: Some(1),
    };
    tx.put_thresholds(Currency::parse("USD").unwrap(), &thresholds)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_commit_refused_after_the_count_keeps_neither() {
    let world = World::new().await;
    let before = standing(&world).await;
    let mut tx = world.transaction().await;
    write(&mut tx).await;
    // An invalid row whose foreign key is only checked at the commit.
    sqlx::raw_sql(
        "PRAGMA defer_foreign_keys = ON; \
         INSERT INTO sessions (id, token_hash, member_id, created_at, last_seen_at, \
         idle_expires_at, absolute_expires_at) VALUES ('s', zeroblob(32), 'nobody', 0, 0, 1, 1)",
    )
    .execute(&mut *tx.tx)
    .await
    .unwrap();

    assert!(tx.commit().await.is_err());

    world.assert_next_writer_can_begin().await;
    assert_eq!(standing(&world).await, before);
    let mut tx = world.transaction().await;
    write(&mut tx).await;
    tx.commit().await.unwrap();
    assert_eq!(standing(&world).await, (before.0 + 1, 1));
}

#[tokio::test]
async fn a_commit_given_up_during_the_count_keeps_neither() {
    let world = World::new().await;
    let before = standing(&world).await;
    let mut tx = world.transaction().await;
    write(&mut tx).await;
    let (hook, entered, held) = hold();
    let mut handle = tx.tx.lock_handle().await.unwrap();
    handle.set_progress_handler(1, hook);
    drop(handle);
    let mut commit = Box::pin(tx.commit());
    assert!(!done_at_once(&mut commit).await);
    wait_until_held(entered).await;

    drop(commit);
    drop(held);

    world.assert_next_writer_can_begin().await;
    assert_eq!(standing(&world).await, before);
}

#[tokio::test]
async fn the_bell_rings_for_a_counted_commit_and_nothing_else() {
    let world = World::new().await;
    let mut bell = world.store.bell();
    let mut dropped = world.transaction().await;
    write(&mut dropped).await;
    drop(dropped);
    world.assert_next_writer_can_begin().await;
    let mut quiet = world.transaction().await;
    write(&mut quiet).await;
    // As `StoreTx::commit_quietly` ends.
    quiet.tx.commit().await.unwrap();
    world.transaction().await.commit().await.unwrap();
    assert!(!done_at_once(bell.rung()).await);

    let mut tx = world.transaction().await;
    write(&mut tx).await;
    tx.commit().await.unwrap();
    assert!(done_at_once(bell.rung()).await);
}

/// Whoever wrote is gone, but not who waits for what it wrote.
#[tokio::test]
async fn a_commit_given_up_while_it_takes_effect_rings_the_bell() {
    let world = World::new().await;
    let mut bell = world.store.bell();
    let mut tx = world.transaction().await;
    write(&mut tx).await;
    let (hook, entered, held) = hold();
    let mut handle = tx.tx.lock_handle().await.unwrap();
    handle.set_commit_hook(hook);
    drop(handle);
    let mut commit = Box::pin(tx.commit());
    assert!(!done_at_once(&mut commit).await);
    wait_until_held(entered).await;
    assert!(!done_at_once(bell.rung()).await, "before it took effect");

    drop(commit);
    // The task that cleans up after it has begun, and waits for SQLite.
    tokio::task::yield_now().await;
    assert!(!done_at_once(bell.rung()).await, "before it was over");
    drop(held);

    let rung = timeout(SOON, bell.rung()).await;
    rung.expect("nobody was told");
    assert_eq!(standing(&world).await.1, 1);
}

#[tokio::test]
async fn a_commit_given_up_while_it_takes_effect_keeps_both() {
    let world = World::new().await;
    let before = standing(&world).await;
    let mut tx = world.transaction().await;
    write(&mut tx).await;
    let (hook, entered, held) = hold();
    let mut handle = tx.tx.lock_handle().await.unwrap();
    handle.set_commit_hook(hook);
    drop(handle);
    let mut commit = Box::pin(tx.commit());
    assert!(!done_at_once(&mut commit).await);
    wait_until_held(entered).await;

    drop(commit);
    drop(held);

    world.assert_next_writer_can_begin().await;
    assert_eq!(standing(&world).await, (before.0 + 1, 1));
}

/// A read has no turn to write, so its end must not ask for the lock: another's write would
/// have it wait, or refuse it once what it read is no longer the latest.
#[tokio::test]
async fn a_read_ends_whoever_writes_meanwhile() {
    let world = World::new().await;
    let read = async || {
        let mut read = world.store.begin_read().await.unwrap();
        // It sees the database as it is from its first question on.
        assert!(read.thresholds().await.unwrap().is_empty());
        read
    };
    let (during, after) = (read().await, read().await);
    let mut tx = world.transaction().await;
    write(&mut tx).await;

    let ended = timeout(SOON, during.commit()).await;
    ended.expect("it waited for the writer").unwrap();

    tx.commit().await.unwrap();
    let written = standing(&world).await;
    after.commit().await.unwrap();
    assert_eq!(standing(&world).await, written);
}

/// Nothing stops a transaction opened to read from writing, so it is counted as any other.
#[tokio::test]
async fn a_write_in_a_transaction_opened_to_read_is_counted() {
    let world = World::new().await;
    let before = standing(&world).await;
    let mut tx = world.store.begin_read().await.unwrap();
    write(&mut tx).await;
    tx.commit().await.unwrap();
    assert_eq!(standing(&world).await, (before.0 + 1, 1));
}
