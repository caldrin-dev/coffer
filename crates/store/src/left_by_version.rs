//! Databases as other versions of coffer leave them, for tests.

use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{AssertSqlSafe, SqlitePool};

use crate::StoreError;
use crate::found::MIGRATOR;

/// The last migration of coffer 0.4.0.
pub const VERSION_OF_0_4_0: i64 = 29;

/// A database made with this repository's migrations up to one of them, held open for writing
/// as the server of that version does.
#[derive(Debug)]
pub struct LeftByVersion {
    pool: SqlitePool,
}

impl LeftByVersion {
    /// Create a database at `path` with the migrations through `version`.
    ///
    /// # Errors
    ///
    /// Fails if it can't be created or a migration fails.
    pub async fn create(path: &Path, version: i64) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .connect_with(options)
            .await
            .map_err(StoreError::from_sqlx)?;
        MIGRATOR
            .run_to(version, &pool)
            .await
            .map_err(StoreError::backend)?;
        Ok(Self { pool })
    }

    /// Run `sql`, which may be several statements.
    ///
    /// # Errors
    ///
    /// Fails if a statement does.
    pub async fn execute(&self, sql: String) -> Result<(), StoreError> {
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Stop using it, as a server that stops does.
    pub async fn close(self) {
        self.pool.close().await;
    }
}

/// The whole schema and every row of the database at `path`, one per line, read without
/// changing it: two databases that hold the same give the same.
///
/// # Errors
///
/// Fails if it can't be read.
pub async fn contents_for_tests(path: &Path) -> Result<Vec<String>, StoreError> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(StoreError::from_sqlx)?;
    let schema: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT type, name, coalesce(sql, '') FROM sqlite_schema ORDER BY type, name",
    )
    .fetch_all(&pool)
    .await
    .map_err(StoreError::from_sqlx)?;
    let mut contents = Vec::new();
    for (kind, name, sql) in schema {
        if kind == "table" {
            let columns: Vec<String> = sqlx::query_scalar(
                "SELECT format('quote(\"%w\")', name) FROM pragma_table_info(?)",
            )
            .bind(&name)
            .fetch_all(&pool)
            .await
            .map_err(StoreError::from_sqlx)?;
            let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT {} FROM \"{name}\" ORDER BY 1",
                columns.join(" || ',' || ")
            )))
            .fetch_all(&pool)
            .await
            .map_err(StoreError::from_sqlx)?;
            contents.extend(rows.into_iter().map(|row| format!("{name}: {row}")));
        }
        contents.push(format!("{kind} {name}: {sql}"));
    }
    pool.close().await;
    Ok(contents)
}
