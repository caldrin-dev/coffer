//! The line writers wait in: it holds no connection, it is fair, and a turn comes back
//! however its writer ends. What it waits for before that is in `src/open_tx/tests.rs`.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_store::{AuditFilter, PageRequest, Store};
use jiff::Timestamp;
use tempfile::TempDir;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

/// Far less than the 15 s a writer waits, far more than anything here needs that doesn't
/// wait for a writer.
const SOON: Duration = Duration::from_secs(8);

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

/// Whether a read answers without waiting for a writer.
async fn can_read(store: &Store) -> bool {
    let read = async {
        store.ping().await.unwrap();
        store
            .list_audit(&AuditFilter::default(), &PageRequest::default())
            .await
            .unwrap();
    };
    timeout(SOON, read).await.is_ok()
}

/// Until `count` writers of `store` wait, in the line or for their transaction to begin.
async fn writers_waiting(store: &Store, count: usize) {
    let waiting = async {
        loop {
            let writers = store.waiting_writers_for_tests();
            if writers.in_line + writers.beginning == count {
                break;
            }
            sleep(Duration::from_millis(1)).await;
        }
    };
    let reached = timeout(SOON, waiting).await;
    reached.expect("another number of writers waits");
}

/// Polls `writer` once, which puts it in the line behind whoever has the turn.
async fn join_the_line<F: Future>(writer: &mut Pin<Box<F>>) {
    let done = poll_fn(|cx| Poll::Ready(writer.as_mut().poll(cx).is_ready())).await;
    assert!(!done, "a writer didn't wait for its turn");
}

async fn twelve_writers_leave_reads_alone(store: &Store, holder: &Store) {
    let held = holder.begin().await.unwrap();
    let writers: Vec<_> = (0..12)
        .map(|_| {
            let store = store.clone();
            tokio::spawn(async move { write(&store, "waited").await })
        })
        .collect();
    writers_waiting(store, 12).await;

    assert!(can_read(store).await, "a read waited for the writers");

    writers_waiting(store, 12).await;
    drop(held);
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

/// `SQLite` goes on waiting for the lock when the request is gone, on its connection.
#[tokio::test]
async fn cancelled_writers_behind_another_process_leave_connections_for_reads() {
    let (dir, store) = open().await;
    let other = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    let held = other.begin().await.unwrap();

    for _ in 0..15 {
        let cancelled = {
            let store = store.clone();
            tokio::spawn(async move { store.begin().await })
        };
        writers_waiting(&store, 1).await;
        cancelled.abort();
        assert!(cancelled.await.unwrap_err().is_cancelled());
        assert!(can_read(&store).await, "cancelled writers kept connections");
    }

    drop(held);
    assert!(can_write(&store).await);
}

#[tokio::test]
async fn writers_get_their_turn_in_the_order_they_asked() {
    let (_dir, store) = open().await;
    let held = store.begin().await.unwrap();
    let mut writers = Vec::new();
    for _ in 0..20 {
        let mut writer = Box::pin(store.begin());
        join_the_line(&mut writer).await;
        writers.push(writer);
    }
    held.commit().await.unwrap();

    // Only the one waited for runs, so a turn given to any other would stay with it.
    for writer in writers {
        let tx = timeout(SOON, writer).await.expect("another went first");
        tx.unwrap().commit().await.unwrap();
    }
}

#[tokio::test]
async fn a_writer_that_leaves_the_line_holds_up_nobody() {
    let (_dir, store) = open().await;
    let held = store.begin().await.unwrap();
    let mut left = Box::pin(store.begin());
    join_the_line(&mut left).await;
    let mut next = Box::pin(can_write(&store));
    join_the_line(&mut next).await;

    drop(left);
    held.commit().await.unwrap();

    assert!(next.await);
}

/// Starts a writer that does `then` in its transaction, and waits until it is open.
async fn writer_in_its_transaction<F>(
    store: &Store,
    then: impl FnOnce() -> F + Send + 'static,
) -> JoinHandle<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let store = store.clone();
    let (opened, open) = oneshot::channel();
    let writer = tokio::spawn(async move {
        let _tx = store.begin().await.unwrap();
        opened.send(()).unwrap();
        then().await;
    });
    timeout(SOON, open).await.unwrap().unwrap();
    writer
}

#[tokio::test]
async fn a_writer_stopped_in_its_transaction_gives_its_turn_back() {
    let (_dir, store) = open().await;
    let stopped = writer_in_its_transaction(&store, std::future::pending).await;

    stopped.abort();
    assert!(stopped.await.unwrap_err().is_cancelled());

    assert!(can_write(&store).await);
}

#[tokio::test]
async fn a_writer_that_panics_gives_its_turn_back() {
    let (_dir, store) = open().await;
    let panicked = writer_in_its_transaction(&store, async || panic!("a writer's panic")).await;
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
