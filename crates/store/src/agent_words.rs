//! What agents leave the household in words, reports and questions, is kept in the same way: a row
//! each, never changed or deleted, under the token that left it and an id that grows with time.
//! Here is how such a table is read a page at a time and counted.

use std::str::FromStr;

use coffer_domain::ids::AgentTokenId;
use jiff::Timestamp;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use crate::audit::first_millisecond_from;
use crate::convert::text;
use crate::{Page, PageRequest, StoreError};

/// A table with the columns `id`, `agent_id` and `created_at`, and how its rows are read.
pub(crate) struct AgentWords<T> {
    pub(crate) table: &'static str,
    /// What selects its rows, up to the `WHERE`.
    pub(crate) select: &'static str,
    pub(crate) read: fn(&SqliteRow) -> Result<T, StoreError>,
}

impl<T> AgentWords<T> {
    /// The rows of `agent`, or everyone's for `None`, that `narrow` leaves (it adds `AND …`),
    /// newest first by id, those before `after`: an id that is only compared, so one of no row, or
    /// of another agent's, answers alike.
    ///
    /// A row that can't be read is left out and its id logged. It takes its place in the page all
    /// the same, so a page may hold fewer than `limit`, or none, and still have a `next`.
    ///
    /// `next` is always an `Id` that `after` can be: a page ends at its last row that has one, and
    /// only when none of its rows has does it go on to as many again.
    pub(crate) async fn page<Id: FromStr>(
        &self,
        pool: &SqlitePool,
        agent: Option<AgentTokenId>,
        narrow: impl Fn(&mut QueryBuilder<Sqlite>),
        after: Option<String>,
        limit: u32,
    ) -> Result<Page<T>, StoreError> {
        let limit = PageRequest { after: None, limit }.effective_limit();
        let mut before = after;
        loop {
            let mut query = QueryBuilder::<Sqlite>::new(self.select);
            query.push(" WHERE 1 = 1");
            if let Some(agent) = agent {
                self.push_column(&mut query, " AND ", "agent_id = ");
                query.push_bind(agent.to_string());
            }
            narrow(&mut query);
            if let Some(before) = before.take() {
                self.push_column(&mut query, " AND ", "id < ");
                query.push_bind(before);
            }
            self.push_column(&mut query, " ORDER BY ", "id DESC LIMIT ");
            // One extra row tells whether another page exists.
            query.push_bind(i64::from(limit) + 1);
            let rows = query.build().fetch_all(pool).await;
            let mut rows = rows.map_err(StoreError::from_sqlx)?;

            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let mut items = Vec::new();
            let mut last = None;
            for row in &rows {
                let id = text(row, "id")?;
                if let Ok(item) = (self.read)(row) {
                    items.push(item);
                } else {
                    // The error could hold the words, so only the id is logged.
                    tracing::error!(table = self.table, %id, "an agent's words can't be read");
                }
                if id.parse::<Id>().is_ok() {
                    last = Some(id.clone());
                }
                before = Some(id);
            }
            if !more || last.is_some() {
                let next = last.filter(|_| more);
                return Ok(Page { items, next });
            }
        }
    }

    /// Pushes `before`, then the table's own column and what follows it in `column`.
    fn push_column(&self, query: &mut QueryBuilder<Sqlite>, before: &str, column: &str) {
        query.push(before).push(self.table).push(".").push(column);
    }

    /// The row whose id is `id`.
    ///
    /// # Errors
    ///
    /// `NotFound` without one; backend failures, a row that can't be read among them.
    pub(crate) async fn one(
        &self,
        conn: &mut SqliteConnection,
        id: String,
    ) -> Result<T, StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new(self.select);
        self.push_column(&mut query, " WHERE ", "id = ");
        let row = query.push_bind(id).build().fetch_optional(conn).await;
        (self.read)(
            &row.map_err(StoreError::from_sqlx)?
                .ok_or(StoreError::NotFound)?,
        )
    }

    /// How many rows `agent` left at or after `from` and before `to`, those that can't be read
    /// included.
    pub(crate) async fn count(
        &self,
        conn: &mut SqliteConnection,
        agent: AgentTokenId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<u64, StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new("SELECT count(*) FROM ");
        query.push(self.table).push(" WHERE agent_id = ");
        query
            .push_bind(agent.to_string())
            .push(" AND created_at >= ");
        query.push_bind(first_millisecond_from(from));
        query
            .push(" AND created_at < ")
            .push_bind(first_millisecond_from(to));
        let count: i64 = query
            .build_query_scalar()
            .fetch_one(conn)
            .await
            .map_err(StoreError::from_sqlx)?;
        u64::try_from(count).map_err(StoreError::backend)
    }
}
