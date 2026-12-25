//! The new, empty database most tests start from, and that it is what [`Store::open`] makes.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::collections::BTreeSet;
use std::path::Path;

use coffer_store::{Store, StoreError, contents_for_tests};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;
use tempfile::TempDir;

/// A new, empty database in a directory of its own, named `coffer.db`.
pub(crate) async fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_fresh_for_tests(&dir.path().join("coffer.db"))
        .await
        .unwrap();
    (dir, store)
}

/// What a new database holds, with what is each database's own set apart.
struct Held {
    /// The schema and every row, without the values below.
    shared: Vec<String>,
    /// The key of the ids of buyers' names.
    key: String,
    /// When each migration ran.
    migrated_at: Vec<String>,
}

async fn held(path: &Path) -> Held {
    let mut held = Held {
        shared: Vec::new(),
        key: String::new(),
        migrated_at: Vec::new(),
    };
    for line in contents_for_tests(path).await.unwrap() {
        if let Some(key) = line.strip_prefix("buyer_id_key: ") {
            key.clone_into(&mut held.key);
        } else if line.starts_with("_sqlx_migrations: ") {
            let mut values: Vec<&str> = line.split(',').collect();
            assert_eq!(values.len(), 6, "the columns of sqlx's table");
            let took = values.pop().unwrap();
            assert!(took.parse::<i64>().is_ok(), "how long it took comes last");
            held.migrated_at.push(values.remove(2).to_owned());
            held.shared.push(values.join(","));
        } else {
            held.shared.push(line);
        }
    }
    held
}

/// What a database keeps outside its tables.
async fn settings(path: &Path) -> Vec<String> {
    let options = SqliteConnectOptions::new().filename(path);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    let settings = sqlx::query_scalar(
        "SELECT 'journal ' || journal_mode FROM pragma_journal_mode \
         UNION ALL SELECT 'page ' || page_size FROM pragma_page_size \
         UNION ALL SELECT 'encoding ' || encoding FROM pragma_encoding \
         UNION ALL SELECT 'vacuum ' || auto_vacuum FROM pragma_auto_vacuum \
         UNION ALL SELECT 'user ' || user_version FROM pragma_user_version \
         UNION ALL SELECT 'application ' || application_id FROM pragma_application_id \
         UNION ALL SELECT 'integrity ' || integrity_check FROM pragma_integrity_check",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    pool.close().await;
    settings
}

/// If this fails for a new migration, that migration writes something no two databases share, or
/// the time: `RENEW` in `src/fresh.rs` makes it anew in each copy, and `held` sets it apart.
#[tokio::test]
async fn a_copied_database_is_a_migrated_one_with_a_key_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let paths = ["migrated", "migrated too", "copied", "copied too"].map(|it| dir.path().join(it));
    for path in &paths[..2] {
        Store::open(path).await.unwrap();
    }
    for path in &paths[2..] {
        Store::open_fresh_for_tests(path).await.unwrap();
    }

    let migrated = held(&paths[0]).await;
    let expected = settings(&paths[0]).await;
    assert_eq!(expected.len(), 7);
    let mut keys = BTreeSet::from([migrated.key]);
    for path in &paths[1..] {
        let case = path.file_name().unwrap().display();
        let other = held(path).await;
        assert!(other.shared == migrated.shared, "{case}: other contents");
        assert_eq!(settings(path).await, expected, "{case}");
        assert!(keys.insert(other.key), "{case}: another's key");
        assert_eq!(
            other.migrated_at.len(),
            migrated.migrated_at.len(),
            "{case}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().mode();
            assert_eq!(mode(path), mode(&paths[0]), "{case}");
        }
    }
}

/// The migrations that read the clock, each with why what it writes is no matter in a copy.
const READS_THE_CLOCK: [(&str, &str); 1] = [(
    "0048_bill_payments.sql",
    "dates the planned items already there, and a new database has none",
)];

enum Token {
    Word(String),
    Text(String),
    Mark(char),
}

/// The words, strings and marks of `sql`, in lower case, without its comments.
fn tokens(sql: &str) -> Vec<Token> {
    let sql = sql.to_ascii_lowercase();
    let mut rest = sql.as_str();
    let mut tokens = Vec::new();
    let in_a_word = |c: char| c.is_alphanumeric() || c == '_';
    while let Some(first) = rest.chars().next() {
        let length = if let Some(comment) = rest.strip_prefix("--") {
            2 + comment.find('\n').unwrap_or(comment.len())
        } else if let Some(comment) = rest.strip_prefix("/*") {
            2 + comment.find("*/").map_or(comment.len(), |end| end + 2)
        } else if first == '\'' {
            // A quote written twice reads as two strings, which changes nothing here.
            let text = &rest[1..];
            let end = text.find('\'').unwrap_or(text.len());
            tokens.push(Token::Text(text[..end].to_owned()));
            text.len().min(end + 1) + 1
        } else if in_a_word(first) {
            let end = rest.find(|c| !in_a_word(c)).unwrap_or(rest.len());
            tokens.push(Token::Word(rest[..end].to_owned()));
            end
        } else {
            if !first.is_whitespace() {
                tokens.push(Token::Mark(first));
            }
            first.len_utf8()
        };
        rest = &rest[length..];
    }
    tokens
}

/// Whether `sql` asks for the present time: by name, as `'now'`, or by giving a date function
/// no time to work on.
fn reads_the_clock(sql: &str) -> bool {
    use Token::{Mark, Text, Word};

    let tokens = tokens(sql);
    let named = tokens.iter().any(|token| match token {
        Word(word) => ["current_timestamp", "current_date", "current_time"].contains(&&**word),
        Text(text) => text == "now",
        Mark(_) => false,
    });
    let without_a_time = tokens.windows(3).any(|call| {
        matches!(call, [Word(name), Mark('('), Mark(')')]
            if ["date", "time", "datetime", "julianday", "unixepoch"].contains(&&**name))
    });
    let formatted_without_a_time = tokens.windows(4).any(
        |call| matches!(call, [Word(name), Mark('('), Text(_), Mark(')')] if name == "strftime"),
    );
    named || without_a_time || formatted_without_a_time
}

/// Each migration's file name and text.
fn migrations() -> Vec<(String, String)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut migrations: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, std::fs::read_to_string(entry.path()).unwrap())
        })
        .collect();
    migrations.sort();
    migrations
}

/// A copy has the times of when its template was migrated, and two databases migrated in one
/// second, or day, don't show it. So a migration that reads the clock is looked at here: it
/// goes in `READS_THE_CLOCK` with why that is no matter, or `RENEW` in `src/fresh.rs` makes
/// its value anew.
#[test]
fn no_migration_writes_the_time_into_a_new_database_unnoticed() {
    let reading: Vec<String> = migrations()
        .into_iter()
        .filter(|(_, sql)| reads_the_clock(sql))
        .map(|(name, _)| name)
        .collect();
    assert_eq!(reading, READS_THE_CLOCK.map(|(name, _)| name));
}

#[test]
fn every_way_of_reading_the_clock_is_seen() {
    let (name, sql) = migrations().pop().unwrap();
    assert!(!reads_the_clock(&sql), "{name}");
    for added in [
        "UPDATE t SET at = CURRENT_TIMESTAMP;",
        "UPDATE t SET at = current_date;",
        "UPDATE t SET at = Current_Time;",
        "UPDATE t SET at = datetime('NOW');",
        "UPDATE t SET at = date ( );",
        "UPDATE t SET at = time();",
        "UPDATE t SET at = julianday( /* today */ );",
        "UPDATE t SET at = unixepoch() * 1000;",
        "UPDATE t SET at = strftime('%Y-%m');",
        "UPDATE t SET at = strftime('%s', 'now');",
        "CREATE TABLE t (at TEXT DEFAULT (datetime('now', '-1 day')));",
    ] {
        assert!(reads_the_clock(&format!("{sql}\n{added}\n")), "{added}");
    }
    for added in [
        "-- CURRENT_TIMESTAMP, date('now')",
        "/* datetime() */",
        "UPDATE t SET at = date(created_at / 1000, 'unixepoch');",
        "UPDATE t SET at = strftime('%Y-%m', owed_from);",
        "UPDATE t SET at = 'known -- now';",
    ] {
        assert!(!reads_the_clock(&format!("{sql}\n{added}\n")), "{added}");
    }
}

#[tokio::test]
async fn copies_share_nothing_that_is_written() {
    let (_dir, store) = open().await;
    let (_other_dir, other) = open().await;
    assert_eq!(store.household_changes().await.unwrap().number, 0);

    let mut tx = store.begin().await.unwrap();
    let currency = coffer_domain::money::Currency::parse("USD").unwrap();
    let thresholds = coffer_domain::plan::CurrencyThresholds {
        auto_cover_minor: Some(500),
    };
    tx.put_thresholds(currency, &thresholds).await.unwrap();
    tx.commit().await.unwrap();

    assert!(store.household_changes().await.unwrap().number > 0);
    assert_eq!(other.household_changes().await.unwrap().number, 0);
    let (_later_dir, later) = open().await;
    assert_eq!(later.household_changes().await.unwrap().number, 0);
}

#[tokio::test]
async fn a_database_already_there_is_never_replaced() {
    let (dir, store) = open().await;
    let again = Store::open_fresh_for_tests(&dir.path().join("coffer.db")).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))));
    store.ping().await.unwrap();
}
