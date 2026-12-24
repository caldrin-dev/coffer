//! However a transaction ends, the next writer's turn comes once `SQLite`'s lock is free, not
//! before, and the connection goes back only if it is clean.

mod counting;

use std::convert::Infallible;
use std::future::{Future, poll_fn};
use std::path::PathBuf;
use std::pin::pin;
use std::sync::mpsc;
use std::task::Poll;
use std::time::Duration;

use futures_util::stream;
use sqlx::sqlite::{SqliteConnectOptions, SqliteQueryResult, SqliteRow};
use sqlx::{ConnectOptions as _, Connection as _, Either};
use tempfile::TempDir;
use tokio::sync::oneshot;
use tokio::time::timeout;

use super::{Part, completed, run};
use crate::write_line::Turn;
use crate::writer::Writer;
use crate::{Store, StoreTx};

/// Far less than the 15 s a writer waits, far more than any of this needs.
const SOON: Duration = Duration::from_secs(10);

/// A statement that keeps the connection busy long after it was sent.
const LONG: &str = "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n \
                    WHERE x < 1000000) SELECT count(*) FROM n";

struct World {
    _dir: TempDir,
    path: PathBuf,
    store: Store,
}

impl World {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("coffer.db");
        let store = Store::open(&path).await.unwrap();
        Self {
            _dir: dir,
            path,
            store,
        }
    }

    async fn transaction(&self) -> StoreTx {
        let turn = self.next_turn().await;
        self.store.open_tx(turn, Writer::System).await.unwrap()
    }

    async fn next_turn(&self) -> Turn {
        let turn = timeout(SOON, self.store.write_line.turn()).await;
        turn.expect("the turn never came back").unwrap()
    }

    /// Whether `SQLite`'s lock is free this very moment.
    async fn lock_is_free(&self) -> bool {
        let options = SqliteConnectOptions::new()
            .filename(&self.path)
            .busy_timeout(Duration::ZERO);
        let mut other = options.connect().await.unwrap();
        let begun = sqlx::raw_sql("BEGIN IMMEDIATE").execute(&mut other).await;
        other.close().await.unwrap();
        begun.is_ok()
    }

    /// The next writer gets its turn, and finds the lock free.
    async fn assert_next_writer_can_begin(&self) {
        let _turn = self.next_turn().await;
        assert!(
            self.lock_is_free().await,
            "the turn came before the rollback had run"
        );
    }
}

/// Polls `work` once: whether it is already done.
async fn done_at_once(work: impl Future) -> bool {
    let mut work = pin!(work);
    poll_fn(|cx| Poll::Ready(work.as_mut().poll(cx).is_ready())).await
}

/// Keeps the connection's thread inside `SQLite` until it is dropped.
type Held = mpsc::Sender<Infallible>;

/// A hook for `SQLite` to call that stops the first time until its [`Held`] is dropped, and
/// says through the receiver that it is there. It lets the work go on.
fn hold() -> (
    impl FnMut() -> bool + Send + 'static,
    oneshot::Receiver<()>,
    Held,
) {
    let (held, released) = mpsc::channel();
    let (entering, entered) = oneshot::channel();
    let mut first = Some((entering, released));
    let hook = move || {
        if let Some((entering, released)) = first.take() {
            // Nobody listening, or nobody left to release it: the work goes on either way.
            let _ = entering.send(());
            let _ = released.recv();
        }
        true
    };
    (hook, entered, held)
}

/// Waits until `SQLite` is held in the hook.
async fn wait_until_held(entered: oneshot::Receiver<()>) {
    let entered = timeout(SOON, entered).await;
    entered.expect("SQLite never reached the hook").unwrap();
}

/// Leaves `tx` in the middle of a statement, as a request that goes away does. The statement
/// stays there until what is returned is dropped.
async fn start_a_long_statement(tx: &mut StoreTx) -> Held {
    let (hook, entered, held) = hold();
    let mut handle = tx.tx.lock_handle().await.unwrap();
    handle.set_progress_handler(1, hook);
    drop(handle);
    let mut statement = Box::pin(sqlx::raw_sql(LONG).execute(&mut *tx.tx));
    assert!(!done_at_once(&mut statement).await);
    wait_until_held(entered).await;
    held
}

#[tokio::test]
async fn a_dropped_transaction_keeps_its_turn_until_it_is_rolled_back() {
    let world = World::new().await;
    let mut tx = world.transaction().await;
    let held = start_a_long_statement(&mut tx).await;

    drop(tx);

    assert!(
        !done_at_once(world.store.write_line.turn()).await,
        "the turn came before the rollback had run"
    );
    drop(held);
    world.assert_next_writer_can_begin().await;
}

#[tokio::test]
async fn a_panic_keeps_the_turn_until_the_transaction_is_rolled_back() {
    let world = World::new().await;
    let mut tx = world.transaction().await;
    let held = start_a_long_statement(&mut tx).await;
    let panicked = tokio::spawn(async move {
        let _tx = tx;
        panic!("a writer's panic");
    });
    assert!(panicked.await.unwrap_err().is_panic());

    assert!(
        !done_at_once(world.store.write_line.turn()).await,
        "the turn came before the rollback had run"
    );
    drop(held);
    world.assert_next_writer_can_begin().await;
}

#[tokio::test]
async fn a_failed_commit_keeps_its_turn_until_it_is_rolled_back() {
    let world = World::new().await;
    let mut tx = world.transaction().await;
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

    assert!(
        !done_at_once(world.store.write_line.turn()).await,
        "the turn came before the rollback had run"
    );
    world.assert_next_writer_can_begin().await;
}

/// A commit whose request goes away leaves its connection fit for the next transaction to be
/// rolled back on.
#[tokio::test]
async fn a_commit_left_half_way_leaves_a_connection_that_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open_with_one_connection_for_tests(&path)
        .await
        .unwrap();
    let world = World {
        _dir: dir,
        path,
        store,
    };
    let mut tx = world.transaction().await;
    let (hook, entered, held) = hold();
    let mut handle = tx.tx.lock_handle().await.unwrap();
    handle.set_commit_hook(hook);
    drop(handle);
    let mut commit = Box::pin(tx.commit());
    assert!(!done_at_once(&mut commit).await);
    wait_until_held(entered).await;

    drop(commit);

    assert!(
        !done_at_once(world.store.write_line.turn()).await,
        "the turn came before the commit had run"
    );
    drop(held);
    drop(world.transaction().await);

    world.assert_next_writer_can_begin().await;
}

#[tokio::test]
async fn a_connection_that_cannot_be_rolled_back_is_discarded() {
    let world = World::new().await;
    let mut tx = world.transaction().await;
    // Interrupts every statement from here on.
    let mut handle = tx.tx.lock_handle().await.unwrap();
    handle.set_progress_handler(1, || false);
    drop(handle);
    let connections = world.store.pool.size();

    drop(tx);

    world.assert_next_writer_can_begin().await;
    assert_eq!(world.store.pool.size(), connections - 1);
}

#[tokio::test]
async fn a_transaction_dropped_outside_the_runtime_is_rolled_back() {
    let world = World::new().await;
    let tx = world.transaction().await;

    let dropped = std::thread::spawn(move || drop(tx)).join();

    assert!(dropped.is_ok(), "dropping it panicked");
    world.assert_next_writer_can_begin().await;
}

#[test]
fn a_transaction_that_outlives_the_runtime_is_dropped_quietly() {
    let start = || {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
    };
    let runtime = start();
    let (world, tx) = runtime.block_on(async {
        let world = World::new().await;
        let tx = world.transaction().await;
        (world, tx)
    });
    drop(runtime);

    let dropped = std::thread::spawn(move || drop(tx)).join();

    assert!(dropped.is_ok(), "dropping it panicked");
    start().block_on(async {
        let free = async {
            while !world.lock_is_free().await {
                tokio::task::yield_now().await;
            }
        };
        let freed = timeout(SOON, free).await;
        freed.expect("the lock was never freed");
    });
}

#[tokio::test]
async fn every_statement_of_a_transaction_says_that_it_ran() {
    let world = World::new().await;
    let mut connection = world.store.pool.acquire().await.unwrap();

    for statement in [
        "BEGIN",
        "COMMIT",
        "BEGIN IMMEDIATE",
        "SAVEPOINT part",
        "ROLLBACK TO part",
        "RELEASE part",
        "COMMIT",
        "BEGIN",
        "ROLLBACK",
    ] {
        let ran = run(&mut connection, statement).await;
        assert!(ran.is_ok(), "{statement} gave no result");
    }
}

#[tokio::test]
async fn a_part_of_a_transaction_is_kept_or_undone_as_one() {
    let world = World::new().await;
    let mut tx = world.transaction().await;

    for (table, keep) in [("kept", true), ("undone", false)] {
        let mut part = Part::of(&mut tx.tx).begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE TABLE {table} (x)")))
            .execute(part.connection())
            .await
            .unwrap();
        part.end(keep).await.unwrap();
    }
    tx.commit().await.unwrap();

    let written: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE name IN ('kept', 'undone')")
            .fetch_all(&world.store.pool)
            .await
            .unwrap();
    assert_eq!(written, ["kept"]);
}

/// The part's own end doesn't hide what was written in it, nor does one left open.
#[tokio::test]
async fn what_a_part_wrote_is_counted() {
    for ended in [true, false] {
        let world = World::new().await;
        let before = counting::standing(&world).await;
        let mut tx = world.transaction().await;
        let mut part = Part::of(&mut tx.tx).begin().await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO currency_thresholds (currency, auto_cover_minor) VALUES ('USD', 1)",
        )
        .execute(part.connection())
        .await
        .unwrap();
        if ended {
            part.end(true).await.unwrap();
        }
        tx.commit().await.unwrap();
        let after = counting::standing(&world).await;
        assert_eq!(after, (before.0 + 1, 1), "{ended}");
    }
}

/// What a connection's thread leaves when it dies after it took a statement.
#[tokio::test]
async fn a_statement_with_no_result_is_a_crashed_worker() {
    let nothing = stream::empty::<sqlx::Result<Either<SqliteQueryResult, SqliteRow>>>();

    let ran = completed(nothing).await;

    assert!(matches!(ran, Err(sqlx::Error::WorkerCrashed)));
}

#[test]
fn a_clean_up_unfinished_at_shutdown_leaves_nothing_written() {
    let start = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let runtime = start();
    let (world, held) = runtime.block_on(async {
        let world = World::new().await;
        let mut tx = world.transaction().await;
        sqlx::raw_sql("CREATE TABLE unfinished (x)")
            .execute(&mut *tx.tx)
            .await
            .unwrap();
        let held = start_a_long_statement(&mut tx).await;
        drop(tx);
        // The clean-up starts, and waits behind the long statement.
        tokio::task::yield_now().await;
        assert!(!done_at_once(world.store.write_line.turn()).await);
        (world, held)
    });

    drop(runtime);
    drop(held);

    start().block_on(async {
        let free = async {
            while !world.lock_is_free().await {
                tokio::task::yield_now().await;
            }
        };
        timeout(SOON, free).await.expect("the lock was never freed");
        let mut other = SqliteConnectOptions::new()
            .filename(&world.path)
            .connect()
            .await
            .unwrap();
        let written = sqlx::query("SELECT 1 FROM sqlite_master WHERE name = 'unfinished'")
            .fetch_optional(&mut other)
            .await
            .unwrap();
        assert!(written.is_none(), "the unfinished write was kept");
        other.close().await.unwrap();
    });
}
