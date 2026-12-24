//! A database as a coffer of some version left it, looked at before anything changes it.
//!
//! Migrations go one way, so whether to run them is the caller's decision, made on what is
//! found here. Everything in this file goes through a read-only connection.

use std::path::{Path, PathBuf};

use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{SqliteConnection, SqlitePool};

use crate::{BUSY_TIMEOUT, Store, StoreError};

pub(crate) static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// How a database stands to this version of coffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// It holds nothing: whatever created it stopped before the first migration.
    Empty,
    /// This version would migrate it.
    Older,
    /// This version uses it as it is.
    Current,
    /// It has migrations this version doesn't know.
    Newer,
}

/// An existing database, open for reading only.
#[derive(Debug)]
pub struct FoundDatabase {
    pool: SqlitePool,
    path: PathBuf,
    form: Form,
    version: i64,
}

impl FoundDatabase {
    /// Open the database at `path` without creating, migrating or changing anything.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotCoffer`] if the file isn't a database of coffer's; otherwise a failure
    /// to open or read it, a missing file included.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .busy_timeout(BUSY_TIMEOUT)
            // As in `Store::open`: a copy must not need a temporary directory.
            .pragma("temp_store", "memory");
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(StoreError::from_opening)?;
        // One transaction, so that a migration running elsewhere is seen whole or not at all.
        let mut tx = pool.begin().await.map_err(StoreError::from_opening)?;
        let (form, version) = read_form(&mut tx).await?;
        drop(tx);
        Ok(Self {
            pool,
            path: path.to_owned(),
            form,
            version,
        })
    }

    #[must_use]
    pub fn form(&self) -> Form {
        self.form
    }

    /// The number of the last migration it has; 0 for an empty one.
    #[must_use]
    pub fn version(&self) -> i64 {
        self.version
    }

    /// Write a consistent copy of it to `dest`, in the version it has, using `VACUUM INTO`.
    /// A server may be running on it.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] if `dest` already exists; otherwise a backend
    /// error if the copy fails.
    pub async fn copy_to(&self, dest: &Path) -> Result<(), StoreError> {
        if dest.try_exists().map_err(StoreError::backend)? {
            return Err(StoreError::Conflict("backup destination already exists"));
        }
        let dest = dest.to_str().ok_or_else(|| {
            StoreError::backend(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "backup path is not valid UTF-8",
            ))
        })?;
        sqlx::query("VACUUM INTO ?")
            .bind(dest)
            .execute(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Open it for use, applying the migrations it lacks. That can't be undone.
    ///
    /// # Errors
    ///
    /// As [`Store::open`].
    pub async fn into_store(self) -> Result<Store, StoreError> {
        self.pool.close().await;
        self.refuse_newer()?;
        Store::connect(&self.path).await
    }

    fn refuse_newer(&self) -> Result<(), StoreError> {
        if self.form == Form::Newer {
            return Err(StoreError::WrittenByNewer {
                found: self.version,
                known: Store::newest_version(),
            });
        }
        Ok(())
    }
}

impl Store {
    /// The number of the last migration this version of coffer has.
    #[must_use]
    pub fn newest_version() -> i64 {
        MIGRATOR
            .iter()
            .map(|known| known.version)
            .max()
            .unwrap_or(0)
    }
}

async fn read_form(conn: &mut SqliteConnection) -> Result<(Form, i64), StoreError> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' \
         ESCAPE '\\'",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(StoreError::from_opening)?;
    let migrated = tables.iter().any(|name| name == "_sqlx_migrations");
    let applied: Vec<(i64, Vec<u8>)> = if migrated {
        sqlx::query_as("SELECT version, checksum FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&mut *conn)
            .await
            .map_err(StoreError::from_opening)?
    } else {
        Vec::new()
    };
    let Some((version, _)) = applied.last() else {
        return if tables.len() == usize::from(migrated) {
            Ok((Form::Empty, 0))
        } else {
            Err(StoreError::NotCoffer)
        };
    };
    // Another program can keep its migrations in a table of that name too.
    let started_as_coffer = MIGRATOR
        .iter()
        .next()
        .is_some_and(|first| applied[0].0 == first.version && applied[0].1 == *first.checksum);
    if !started_as_coffer {
        return Err(StoreError::NotCoffer);
    }
    let form = if applied
        .iter()
        .any(|(version, _)| !MIGRATOR.version_exists(*version))
    {
        Form::Newer
    } else if applied.len() < MIGRATOR.iter().count() {
        Form::Older
    } else {
        Form::Current
    };
    Ok((form, *version))
}
