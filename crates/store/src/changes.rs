//! The number that moves with every write, and the commits that move it.
//!
//! The phone app shows a figure it kept for as long as this number stands, so a write that
//! left it alone would leave an old figure shown as current. Moving it is therefore what
//! [`StoreTx::commit`] does by itself, for any transaction that changed a row, triggers and
//! cascades included. Staying quiet has to be asked for, with a reason from [`Quiet`].

use std::sync::Arc;

use coffer_domain::time::IanaZone;
use sqlx::{Row as _, SqliteConnection};

use crate::open_tx::OpenTx;
use crate::writer::Writer;
use crate::{Store, StoreError, StoreTx};

/// Why a transaction doesn't move the number: what it writes shows in no answer that is ever
/// said to be unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quiet {
    /// When a session or a token was last used. Each request may write it, so counting it
    /// would have the app's own questions change their answer.
    LastUse,
    /// An idempotency key reserved or released. The create it is for is counted.
    IdempotencyKey,
}

/// What the household's state is made of in the database, read at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdChanges {
    /// Only ever compared with itself.
    pub number: i64,
    /// `None` while no zone was chosen, and the server's default applies.
    pub timezone: Option<IanaZone>,
}

impl Store {
    /// The number of changes and the household's zone. One small read, whatever the household
    /// holds.
    ///
    /// # Errors
    ///
    /// Backend failures, including a stored name that is not a zone.
    pub async fn household_changes(&self) -> Result<HouseholdChanges, StoreError> {
        read_changes(&self.pool).await
    }
}

pub(crate) async fn read_changes(
    by: impl sqlx::SqliteExecutor<'_>,
) -> Result<HouseholdChanges, StoreError> {
    let row = sqlx::query(
        "SELECT c.number, s.timezone FROM household_changes c \
         LEFT JOIN household_settings s ON s.id = 1 WHERE c.id = 1",
    )
    .fetch_one(by)
    .await
    .map_err(StoreError::from_sqlx)?;
    let timezone: Option<String> = row.try_get("timezone").map_err(StoreError::backend)?;
    Ok(HouseholdChanges {
        number: row.try_get("number").map_err(StoreError::backend)?,
        timezone: timezone
            .map(|name| IanaZone::parse(&name).map_err(StoreError::backend))
            .transpose()?,
    })
}

#[cfg(any(test, feature = "testkit"))]
impl Store {
    /// Whether any write opened the connection that reads what stood before it
    /// ([`StoreTx::before`]).
    #[must_use]
    pub fn has_read_before_for_tests(&self) -> bool {
        self.before.size() > 0
    }
}

impl StoreTx {
    /// The transaction `tx` has just begun in `store`, before anything is written in it.
    pub(crate) async fn begun(
        mut tx: OpenTx,
        writer: Writer,
        store: &Store,
    ) -> Result<Self, StoreError> {
        let changed_before = rows_changed(&mut tx).await?;
        Ok(Self {
            tx,
            before: store.before.clone(),
            writer,
            matcher: Arc::clone(&store.matcher),
            before_agent: None,
            reaching: Some(crate::bills::lowered::Reaching::default()),
            must_match_bills: false,
            bells: store.bells.clone(),
            changed_before,
        })
    }

    /// What is stored without what this transaction wrote, to read: nothing else can commit while
    /// it holds the write lock, so that is what stood before it. It is read on a connection that
    /// only the one writer uses, so this waits for no other request. Commit it once it is read, as
    /// what it holds open keeps the log of writes from being cleared.
    ///
    /// # Errors
    ///
    /// Backend failures, and a transaction that only reads, which holds no lock.
    pub async fn before(&self) -> Result<Self, StoreError> {
        if self.tx.only_reads() {
            return Err(StoreError::Invalid("only a write has a state before it"));
        }
        let connection = self.before.acquire().await.map_err(StoreError::from_sqlx)?;
        let mut tx = OpenTx::new(connection, None).begin().await?;
        let changed_before = rows_changed(&mut tx).await?;
        Ok(Self {
            tx,
            before: self.before.clone(),
            writer: Writer::System,
            matcher: Arc::clone(&self.matcher),
            before_agent: None,
            reaching: None,
            must_match_bills: false,
            bells: self.bells.clone(),
            changed_before,
        })
    }

    /// Commit the transaction, once the bills and payments it touched are matched
    /// ([`Store::match_bills_with`]). If it or the matching changed a row, the household's
    /// number of changes moves with it, both or neither, and the store's bell rings
    /// ([`Store::bell`]).
    ///
    /// # Errors
    ///
    /// Fails if the database rejects the commit, or half a matching can't be taken back;
    /// [`StoreError::OpensBill`], with nothing written, when an agent's change would open a bill
    /// that a member closed.
    pub async fn commit(mut self) -> Result<(), StoreError> {
        // The count takes SQLite's lock to write even when it finds nothing to count, and so may
        // the matching. A read has no turn for that: it would wait for a writer, or be refused
        // after one.
        if self.tx.only_reads() && rows_changed(&mut self.tx).await? == self.changed_before {
            return self.tx.commit().await;
        }
        // Before the count, which so holds the links it makes. Nothing may be written after it.
        self.match_bills().await?;
        Box::pin(self.note_lowered_bills()).await?;
        let unmoved = Box::pin(self.check_whole_bills()).await?;
        // Without its row nothing would ever say that something changed: the number is then
        // NULL, which the table refuses, and the commit fails.
        let count = format!(
            "INSERT INTO household_changes (id, number) \
             SELECT 1, (SELECT number + 1 FROM household_changes WHERE id = 1) \
             WHERE total_changes() <> {} \
             ON CONFLICT (id) DO UPDATE SET number = excluded.number",
            self.changed_before
        );
        self.tx.commit_after(count, &self.bells).await?;
        if let Some(unmoved) = unmoved {
            unmoved.keep();
        }
        Ok(())
    }

    /// Commit the transaction without counting it as a change, for the reason `_why`. Every
    /// call is listed in a test of the server's. It matches no bills, since a link made here
    /// would go uncounted: what an earlier write left noted waits for the next one that counts,
    /// or for the job.
    ///
    /// # Errors
    ///
    /// Fails if the database rejects the commit.
    pub async fn commit_quietly(self, _why: Quiet) -> Result<(), StoreError> {
        self.tx.commit().await
    }
}

/// How many rows `connection` has changed since it was opened, by triggers and foreign keys
/// too.
pub(crate) async fn rows_changed(connection: &mut SqliteConnection) -> Result<i64, StoreError> {
    sqlx::query_scalar("SELECT total_changes()")
        .fetch_one(connection)
        .await
        .map_err(StoreError::from_sqlx)
}
