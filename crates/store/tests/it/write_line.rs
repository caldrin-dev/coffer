//! The line writers wait in: it holds no connection, it is fair, and a turn comes back
//! however its writer ends.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_store::{AuditFilter, PageRequest, Store};
use jiff::Timestamp;
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

/// Far less than the 15 s a writer waits, far more than a free line needs.
const SOON: Duration = Duration::from_secs(5);

async fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    (dir, store)
}

async fn write(store: &Store, action: &str) {
    let mut tx = store.begin().await.unwrap();
    let entry = AuditEntry {
        actor: AuditActor::System {
            reason: "test".to_owned(),
        },
        action: action.to_owned(),
        entity_type: "test".to_owned(),
        entity_id: "test".to_owned(),
        changes: AuditChanges::new(),
    };
    tx.append_audit(Timestamp::UNIX_EPOCH, &entry)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Whether another writer gets its turn soon.
async fn can_write(store: &Store) -> bool {
    timeout(SOON, write(store, "after")).await.is_ok()
}

/// Lets the tasks just started get as far as they can.
async fn settle() {
    sleep(Duration::from_millis(100)).await;
}

async fn twelve_writers_leave_reads_alone(store: &Store, holder: &Store) {
    let held = holder.begin().await.unwrap();
    let release = tokio::spawn(async move {
        sleep(Duration::from_secs(3)).await;
        drop(held);
    });
    let writers: Vec<_> = (0..12)
        .map(|_| {
            let store = store.clone();
            tokio::spawn(async move { write(&store, "waited").await })
        })
        .collect();
    settle().await;

    store.ping().await.unwrap();
    store
        .list_audit(&AuditFilter::default(), &PageRequest::default())
        .await
        .unwrap();

    assert!(
        !release.is_finished(),
        "a read waited for the lock to be released"
    );
    for writer in writers {
        writer.await.unwrap();
    }
}

#[tokio::test]
async fn waiting_writers_leave_connections_for_reads() {
    let (_dir, store) = open().await;
    twelve_writers_leave_reads_alone(&store, &store).await;
}

/// The lock held by another process, which isn't in this one's line.
#[tokio::test]
async fn writers_waiting_for_another_process_leave_connections_for_reads() {
    let (dir, store) = open().await;
    let other = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    twelve_writers_leave_reads_alone(&store, &other).await;
}

#[tokio::test]
async fn writers_get_their_turn_in_the_order_they_asked() {
    let (_dir, store) = open().await;
    let held = store.begin().await.unwrap();
    let finished = Arc::new(Mutex::new(Vec::new()));
    let mut writers = Vec::new();
    for number in 0..20 {
        let (mine, finished) = (store.clone(), Arc::clone(&finished));
        writers.push(tokio::spawn(async move {
            let tx = mine.begin().await.unwrap();
            finished.lock().unwrap().push(number);
            tx.commit().await.unwrap();
        }));
        // This test's runtime has one thread: the writer is in line before the next starts.
        tokio::task::yield_now().await;
    }
    held.commit().await.unwrap();
    for writer in writers {
        writer.await.unwrap();
    }

    assert_eq!(*finished.lock().unwrap(), (0..20).collect::<Vec<_>>());
}

#[tokio::test]
async fn a_writer_that_leaves_the_line_holds_up_nobody() {
    let (_dir, store) = open().await;
    let held = store.begin().await.unwrap();
    let left = {
        let store = store.clone();
        tokio::spawn(async move { store.begin().await })
    };
    settle().await;
    let next = {
        let store = store.clone();
        tokio::spawn(async move { can_write(&store).await })
    };
    settle().await;

    left.abort();
    assert!(left.await.unwrap_err().is_cancelled());
    held.commit().await.unwrap();

    assert!(next.await.unwrap());
}

#[tokio::test]
async fn a_writer_stopped_in_its_transaction_gives_its_turn_back() {
    let (_dir, store) = open().await;
    let stopped = {
        let store = store.clone();
        tokio::spawn(async move {
            let _tx = store.begin().await.unwrap();
            std::future::pending::<()>().await;
        })
    };
    settle().await;

    stopped.abort();
    assert!(stopped.await.unwrap_err().is_cancelled());

    assert!(can_write(&store).await);
}

#[tokio::test]
async fn a_writer_that_panics_gives_its_turn_back() {
    let (_dir, store) = open().await;
    let panicked = {
        let store = store.clone();
        tokio::spawn(async move {
            let _tx = store.begin().await.unwrap();
            panic!("a writer's panic");
        })
    };
    assert!(panicked.await.unwrap_err().is_panic());

    assert!(can_write(&store).await);
}

/// The wait and the kind of failure `SQLite`'s own lock has.
#[tokio::test]
async fn a_wait_that_runs_out_is_a_database_fault() {
    let (_dir, store) = open().await;
    let _held = store.begin().await.unwrap();
    let asked = Instant::now();

    let err = store.begin().await.unwrap_err();

    assert!(err.is_database_fault(), "{err:?}");
    let waited = asked.elapsed();
    assert!(waited >= Duration::from_secs(15), "{waited:?}");
    assert!(waited < Duration::from_secs(20), "{waited:?}");
}
