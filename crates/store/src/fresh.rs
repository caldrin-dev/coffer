//! New databases for tests, copied from one that was migrated once.
//!
//! Running every migration takes most of what a small test takes. The first test to need a
//! database migrates one through [`Store::open`] and leaves its file beside the test binary;
//! every other, in this process or the next, starts from a copy.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use tokio::sync::OnceCell;

use crate::{Store, StoreError};

/// The bytes of a database just migrated, read or made once in each process.
static TEMPLATE: OnceCell<Vec<u8>> = OnceCell::const_new();

/// What the migrations write that no two databases share: the key of the ids of buyers' names,
/// and when each migration ran. `tests/it/fresh.rs` fails for a migration that adds another.
const RENEW: &str = "BEGIN IMMEDIATE; \
     UPDATE buyer_id_key SET key = randomblob(32); \
     UPDATE _sqlx_migrations SET installed_on = CURRENT_TIMESTAMP; \
     COMMIT;";

impl Store {
    /// A new, empty database at `path`, the same as [`Store::open`] makes there but copied
    /// instead of migrated, then opened by [`Store::open`]. A test about opening, migrating or
    /// file modes calls that itself.
    ///
    /// # Errors
    ///
    /// [`StoreError::Conflict`] if there is a file at `path`; otherwise those of
    /// [`Store::open`], or a failure to write the copy.
    pub async fn open_fresh_for_tests(path: &Path) -> Result<Self, StoreError> {
        if path.try_exists().map_err(StoreError::backend)? {
            return Err(StoreError::Conflict("a fresh database needs a new file"));
        }
        let template = TEMPLATE.get_or_try_init(|| template(path)).await?;
        write_new(path, template).map_err(StoreError::backend)?;
        let store = Self::open(path).await?;
        sqlx::raw_sql(RENEW)
            .execute(&store.pool)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(store)
    }
}

/// The template another process left, or a new one, migrated at `path`, which is free again
/// afterwards.
async fn template(path: &Path) -> Result<Vec<u8>, StoreError> {
    let shared = shared_file();
    if let Some(left) = shared.as_deref().and_then(|shared| fs::read(shared).ok()) {
        return Ok(left);
    }
    // Closing the last connection moves the journal into the file and removes it.
    Store::open(path).await?.pool.close().await;
    let migrated = fs::read(path).map_err(StoreError::backend)?;
    fs::remove_file(path).map_err(StoreError::backend)?;
    if let Some(shared) = shared
        && let Err(error) = share(&shared, &migrated)
    {
        // The next process migrates its own.
        tracing::debug!(%error, "the migrated database isn't shared");
    }
    Ok(migrated)
}

/// Where the processes of this very build of the test binary share their template. A change to
/// a migration, to how the store opens a database or to `SQLite` makes another binary, so
/// a template is never older than what it stands for.
fn shared_file() -> Option<PathBuf> {
    let binary = std::env::current_exe().ok()?;
    let built = fs::metadata(&binary).ok()?;
    let at = built.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let name = binary.file_name()?.to_str()?;
    let file = format!("{name}@{}-{}.db", at.as_nanos(), built.len());
    Some(binary.parent()?.join("fresh-databases").join(file))
}

/// Leaves `template` at `shared` for other processes, whole or not at all, and removes those of
/// earlier builds of this binary.
fn share(shared: &Path, template: &[u8]) -> io::Result<()> {
    let (Some(folder), Some(name)) = (shared.parent(), shared.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let name = name.to_string_lossy();
    fs::create_dir_all(folder)?;
    let part = folder.join(format!("{name}.{}", std::process::id()));
    let mut file = File::create(&part)?;
    file.write_all(template)?;
    file.sync_all()?;
    fs::rename(&part, shared)?;
    let binary = name.split_inclusive('@').next().unwrap_or(&name);
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let other = entry.file_name();
        let other = other.to_string_lossy();
        if other.starts_with(binary) && !other.starts_with(&*name) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Writes the file of a database that isn't there yet, with the mode `SQLite` gives one.
fn write_new(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o644);
    options.open(path)?.write_all(contents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_replaces_those_of_earlier_builds_of_its_binary_only() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("fresh-databases");
        share(&folder.join("it-1@100-5.db"), b"earlier").unwrap();
        share(&folder.join("it-2@100-5.db"), b"another binary's").unwrap();

        share(&folder.join("it-1@200-5.db"), b"now").unwrap();
        share(&folder.join("it-1@200-5.db"), b"now").unwrap();

        let entries = fs::read_dir(&folder).unwrap();
        let mut left: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["it-1@200-5.db", "it-2@100-5.db"]);
        assert_eq!(fs::read(folder.join("it-1@200-5.db")).unwrap(), b"now");
    }
}
