//! An open transaction, its connection and its turn to write, which stay together until the
//! transaction has really ended.
//!
//! `sqlx` runs each connection on a thread of its own. When a request goes away, that thread
//! goes on with the statement it was given, `BEGIN IMMEDIATE` included, which waits as long as
//! another process holds the lock, and only then rolls back. A turn given back earlier would
//! let the next writer take one more connection to wait on, until none is left for reading. So
//! whatever ends a transaction but a commit, a task of its own rolls it back, and lets the
//! turn go after.
//!
//! It isn't `sqlx::Transaction`, which rolls back without saying when that is done or whether
//! it worked, and keeps its connection to itself.
//!
//! The rollback's task runs on the runtime that opened the transaction, so that runtime has to
//! keep running: a store is for one continuously running runtime, as the server's is for its
//! whole life. A clean-up unfinished when the runtime shuts down is dropped with its
//! connection, and `SQLite` rolls back what that still has open.

use std::ops::{Deref, DerefMut};

use futures_util::{Stream, TryStreamExt as _};
use sqlx::pool::PoolConnection;
use sqlx::sqlite::SqliteQueryResult;
use sqlx::{Either, Executor as _, Sqlite, SqliteConnection};
use tokio::runtime::Handle;

use crate::StoreError;
use crate::bell::Bells;
use crate::write_line::Turn;

/// Dereferences to its connection. Dropped without [`OpenTx::commit`], it is rolled back.
#[derive(Debug)]
pub(crate) struct OpenTx {
    /// Only taken when this is dropped.
    connection: Option<PoolConnection<Sqlite>>,
    /// `None` for one that only reads.
    turn: Option<Turn>,
    /// Whether there may be something to roll back.
    open: bool,
    /// Who to tell once this has ended, when a counted commit was sent and nobody heard what
    /// came of it: it may have taken effect.
    unheard: Option<Bells>,
    /// Where the rollback runs, wherever this is dropped.
    runtime: Handle,
}

impl OpenTx {
    /// `connection`, with no transaction on it yet.
    pub(crate) fn new(connection: PoolConnection<Sqlite>, turn: Option<Turn>) -> Self {
        Self {
            connection: Some(connection),
            turn,
            open: false,
            unheard: None,
            runtime: Handle::current(),
        }
    }

    /// Start a transaction that takes no lock until it needs one.
    pub(crate) async fn begin(self) -> Result<Self, StoreError> {
        self.start("BEGIN").await
    }

    /// Start a transaction with `statement`.
    pub(crate) async fn begin_with(self, statement: &'static str) -> Result<Self, StoreError> {
        self.start(statement).await
    }

    async fn start(mut self, statement: &'static str) -> Result<Self, StoreError> {
        // Before it is sent: from then on it may take effect, whoever still waits.
        self.open = true;
        run(&mut self, statement)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(self)
    }

    /// Whether this was opened to read: it has no turn to write.
    pub(crate) fn only_reads(&self) -> bool {
        self.turn.is_none()
    }

    pub(crate) async fn commit(mut self) -> Result<(), StoreError> {
        run(&mut self, "COMMIT")
            .await
            .map_err(StoreError::from_sqlx)?;
        self.open = false;
        Ok(())
    }

    /// Runs `count`, a single statement, and commits, both handed to `SQLite` at once: a request
    /// that goes away leaves no wait between them. If `count` fails, nothing is committed. Rings
    /// `bells` once it is committed, if `count` changed a row. When the request goes away
    /// meanwhile, they ring whatever came of it, once that is over.
    pub(crate) async fn commit_after(
        mut self,
        count: String,
        bells: &Bells,
    ) -> Result<(), StoreError> {
        let both = sqlx::AssertSqlSafe(format!("{count}; COMMIT"));
        let (mut ended, mut counted) = (0, false);
        self.unheard = Some(bells.clone());
        {
            let mut steps = self.fetch_many(sqlx::raw_sql(both));
            while let Some(step) = steps.try_next().await.map_err(StoreError::from_sqlx)? {
                if let Either::Left(done) = step {
                    // The commit's own result repeats the count's.
                    counted |= done.rows_affected() > 0;
                    ended += 1;
                }
            }
        }
        // As in `completed`: a connection whose thread died leaves steps that just end.
        if ended != 2 {
            return Err(StoreError::from_sqlx(sqlx::Error::WorkerCrashed));
        }
        self.open = false;
        self.unheard = None;
        if counted {
            bells.ring();
        }
        Ok(())
    }
}

impl Deref for OpenTx {
    type Target = SqliteConnection;

    fn deref(&self) -> &SqliteConnection {
        match &self.connection {
            Some(connection) => connection,
            None => unreachable!("a transaction keeps its connection until it is dropped"),
        }
    }
}

impl DerefMut for OpenTx {
    fn deref_mut(&mut self) -> &mut SqliteConnection {
        match &mut self.connection {
            Some(connection) => connection,
            None => unreachable!("a transaction keeps its connection until it is dropped"),
        }
    }
}

impl Drop for OpenTx {
    fn drop(&mut self) {
        // `sqlx` gives a connection back in a task too, and panics where there is no runtime.
        // One that has stopped drops the tasks it is given, which closes the connection.
        let _inside = self.runtime.enter();
        let Some(connection) = self.connection.take() else {
            return;
        };
        let turn = self.turn.take();
        if self.open {
            let unheard = self.unheard.take();
            self.runtime.spawn(clean_up(connection, turn, unheard));
        }
    }
}

/// A part of an open transaction, kept or undone as one. One never ended goes the way of the
/// transaction.
pub(crate) struct Part<'a>(&'a mut SqliteConnection);

impl<'a> Part<'a> {
    /// A part of the transaction `connection` has open, not started yet.
    pub(crate) fn of(connection: &'a mut SqliteConnection) -> Self {
        Self(connection)
    }

    pub(crate) async fn begin(self) -> Result<Self, StoreError> {
        run(self.0, "SAVEPOINT part")
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(self)
    }

    /// The connection, to write the part on.
    pub(crate) fn connection(&mut self) -> &mut SqliteConnection {
        self.0
    }

    /// Ends the part, keeping what was written in it only if `keep`.
    pub(crate) async fn end(self, keep: bool) -> Result<(), StoreError> {
        if !keep {
            run(self.0, "ROLLBACK TO part")
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        run(self.0, "RELEASE part")
            .await
            .map_err(StoreError::from_sqlx)
    }
}

/// Rolls back what `connection` was left with, and only then lets `turn` go. A connection that
/// can't be rolled back is closed, which ends its transaction, instead of going back. Then
/// `unheard` ring: a commit nobody waited for may have taken effect.
async fn clean_up(
    mut connection: PoolConnection<Sqlite>,
    turn: Option<Turn>,
    unheard: Option<Bells>,
) {
    if roll_back(&mut connection).await.is_err() {
        // Closed or not, nothing is left to do for it.
        let _ = connection.close().await;
    } else {
        drop(connection);
    }
    drop(turn);
    if let Some(bells) = unheard {
        bells.ring();
    }
}

/// Leaves `connection` without a transaction, whether or not it has one, or fails.
async fn roll_back(connection: &mut SqliteConnection) -> sqlx::Result<()> {
    // It fails if none is open: `BEGIN` failed, the commit nobody waited for took effect, or
    // `SQLite` rolled back by itself. That none is open now shows in that one can start.
    let _ = run(connection, "ROLLBACK").await;
    run(connection, "BEGIN").await?;
    run(connection, "ROLLBACK").await
}

/// Runs one statement, and is `Ok` only once `SQLite` says it has run.
pub(crate) async fn run(
    connection: &mut SqliteConnection,
    statement: &'static str,
) -> sqlx::Result<()> {
    completed(connection.fetch_many(sqlx::query(statement))).await
}

/// `Ok` only if `steps` holds the result a statement ends with. A connection whose thread died
/// leaves a stream that just ends, which `sqlx`'s `execute` takes for success.
async fn completed<Row>(
    mut steps: impl Stream<Item = sqlx::Result<Either<SqliteQueryResult, Row>>> + Unpin,
) -> sqlx::Result<()> {
    let mut done = false;
    while let Some(step) = steps.try_next().await? {
        done |= step.is_left();
    }
    if done {
        Ok(())
    } else {
        Err(sqlx::Error::WorkerCrashed)
    }
}

#[cfg(test)]
mod tests;
