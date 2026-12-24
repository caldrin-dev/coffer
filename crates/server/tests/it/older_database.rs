//! Backing up and starting on a database another version of coffer wrote. Migrations go one way,
//! so a backup never runs them, and a start says that it does.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use coffer_domain::ids::TransactionId;
use coffer_server::cli::open_state;
use coffer_server::config::Config;
use coffer_server::secrets::ServerKey;
use coffer_store::{LeftByVersion, Store, VERSION_OF_0_4_0, contents_for_tests};
use tracing::instrument::WithSubscriber as _;

use crate::cli::{Outcome, env, run};
use crate::serve::Captured;

const ALICE: &str = "0199aaaa-0000-7000-8000-000000000001";
const HOLDING: &str = "0199aaaa-0000-7000-8000-000000000002";
const GROCERIES: &str = "0199aaaa-0000-7000-8000-000000000003";

/// The data directory of a server of 0.4.0, which is still running: an admin, an account and a
/// transaction in it.
struct Older {
    dir: tempfile::TempDir,
    server: LeftByVersion,
}

impl Older {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        env(&dir);
        let server = LeftByVersion::create(&database(&dir), VERSION_OF_0_4_0)
            .await
            .unwrap();
        ServerKey::load_or_create(&dir.path().join("secret.key")).unwrap();
        server
            .execute(format!(
                "INSERT INTO members (id, username, display_name, role, created_at) \
                 VALUES ('{ALICE}', 'alice', 'Alice', 'admin', 1); \
                 INSERT INTO accounts (id, name, kind, currency, liquidity, \
                 liquidity_overridden, include_in_net_worth, include_in_forecast, created_at) \
                 VALUES ('{HOLDING}', 'Holding', 'checking', 'USD', 'cash', 0, 1, 1, 1); \
                 INSERT INTO transactions (id, account_id, origin, posted_on, pending, \
                 amount_minor, currency, raw_description, payee_edited, review, \
                 flag_possible_duplicate, flag_source_removed, flag_split_mismatch, created_at, \
                 updated_at) VALUES ('{GROCERIES}', '{HOLDING}', 'manual', '2026-01-02', 0, \
                 -1234, 'USD', 'GROCERIES', 0, 'unreviewed', 0, 0, 0, 1, 1)"
            ))
            .await
            .unwrap();
        Self { dir, server }
    }
}

fn database(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("coffer.db")
}

async fn contents(path: &Path) -> Vec<String> {
    contents_for_tests(path).await.unwrap()
}

async fn run_in(dir: &tempfile::TempDir, args: &[&str]) -> Outcome {
    let mut env = env(dir);
    env.insert("COFFER_LISTEN", "127.0.0.1:0".to_owned());
    tokio::time::timeout(Duration::from_secs(20), run(args, &env))
        .await
        .unwrap_or_else(|_| panic!("{args:?} went on instead of ending"))
}

/// Opens what `serve` runs on and returns what that logged.
async fn start(dir: &tempfile::TempDir) -> String {
    let vars = env(dir);
    let config = Config::from_env(|name| vars.get(name).cloned()).unwrap();
    let log = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_ansi(false)
        .finish();
    open_state(config)
        .with_subscriber(subscriber)
        .await
        .unwrap();
    log.text()
}

async fn assert_transaction_kept(store: &Store, case: &str) {
    let id: TransactionId = GROCERIES.parse().unwrap();
    let kept = store.get_transaction(id).await;
    assert!(kept.is_ok(), "{case}: the transaction is gone");
}

/// Not `assert_eq!`, which would print the rows.
fn assert_same(before: &[String], after: &[String], case: &str) {
    assert!(before == after, "{case}: the schema or the rows differ");
}

#[tokio::test]
async fn a_backup_copies_an_older_database_as_it_is_while_its_server_runs() {
    let Older { dir, server } = Older::new().await;
    let before = contents(&database(&dir)).await;
    let copies = tempfile::tempdir().unwrap();
    let dest = copies.path().join("copy.db");

    let done = run_in(&dir, &["backup", dest.to_str().unwrap()]).await;

    assert_eq!(done.code, ExitCode::SUCCESS);
    assert_same(&before, &contents(&database(&dir)).await, "live");
    assert_same(&before, &contents(&dest).await, "copy");
    server
        .execute("UPDATE members SET display_name = 'Alice B'".to_owned())
        .await
        .unwrap();
    assert_transaction_kept(&Store::open(&dest).await.unwrap(), "restored").await;
}

#[tokio::test]
async fn a_backup_copies_an_older_database_whose_server_stopped() {
    let Older { dir, server } = Older::new().await;
    let before = contents(&database(&dir)).await;
    server.close().await;
    let copies = tempfile::tempdir().unwrap();
    let dest = copies.path().join("copy.db");

    let done = run_in(&dir, &["backup", dest.to_str().unwrap()]).await;

    assert_eq!(done.code, ExitCode::SUCCESS);
    assert_same(&before, &contents(&database(&dir)).await, "live");
    assert_same(&before, &contents(&dest).await, "copy");
}

/// What isn't coffer's is left alone by every command, `serve` included.
#[tokio::test]
async fn a_file_that_is_no_coffer_database_is_refused_and_left_alone() {
    let copies = tempfile::tempdir().unwrap();
    let dest = copies.path().join("copy.db");
    for case in ["text", "no migrations", "other migrations"] {
        let dir = tempfile::tempdir().unwrap();
        env(&dir);
        if case == "text" {
            std::fs::write(database(&dir), b"not a database, but a longer text").unwrap();
        } else {
            let other = LeftByVersion::create(&database(&dir), 0).await.unwrap();
            let sql = if case == "no migrations" {
                "DROP TABLE _sqlx_migrations; CREATE TABLE notes (body TEXT)"
            } else {
                "CREATE TABLE notes (body TEXT); INSERT INTO _sqlx_migrations (version, \
                 description, success, checksum, execution_time) VALUES (1, 'notes', 1, x'00', 1)"
            };
            other.execute(sql.to_owned()).await.unwrap();
            other.close().await;
        }
        let before = std::fs::read(database(&dir)).unwrap();

        for args in [
            &["backup", dest.to_str().unwrap()][..],
            &["serve"],
            &["bootstrap-link"],
            &["rebuild-net-worth"],
            &["replace-server-key"],
        ] {
            let refused = run_in(&dir, args).await;
            assert_eq!(refused.code, ExitCode::from(1), "{case}: {args:?}");
            assert!(
                refused.err.contains("isn't a coffer database"),
                "{case}: {args:?} says why"
            );
        }
        assert!(
            std::fs::read(database(&dir)).unwrap() == before,
            "{case}: the file changed"
        );
        assert_eq!(std::fs::read_dir(copies.path()).unwrap().count(), 0);
    }
}

/// A first start that stopped before its first migration left nothing worth a copy, and
/// nothing in the way of the next start.
#[tokio::test]
async fn a_database_that_holds_nothing_is_not_copied_and_starts() {
    let dir = tempfile::tempdir().unwrap();
    env(&dir);
    let left = LeftByVersion::create(&database(&dir), 0).await.unwrap();
    left.close().await;
    let copies = tempfile::tempdir().unwrap();
    let dest = copies.path().join("copy.db");

    let refused = run_in(&dir, &["backup", dest.to_str().unwrap()]).await;

    assert_eq!(refused.code, ExitCode::from(1));
    assert!(refused.err.contains("empty"));
    assert!(!dest.exists());
    let log = start(&dir).await;
    assert!(!log.contains("migrat"), "a new database isn't migrated");
}

#[tokio::test]
async fn a_start_says_once_what_it_migrates_and_nothing_when_there_is_nothing_to_do() {
    let older = Older::new().await;

    let first = start(&older.dir).await;
    let second = start(&older.dir).await;

    let versions = format!("from={VERSION_OF_0_4_0} to={}", Store::newest_version());
    for said in ["migrating the database", "database migrated"] {
        let lines: Vec<_> = first.lines().filter(|line| line.contains(said)).collect();
        assert_eq!(lines.len(), 1, "{said}");
        assert!(lines[0].contains(&versions), "{said}: which versions");
    }
    assert!(!second.contains("migrat"), "nothing was left to migrate");
    let migrated = Store::open(&database(&older.dir)).await.unwrap();
    assert_transaction_kept(&migrated, "migrated").await;
    let unused = tempfile::tempdir().unwrap();
    let new = start(&unused).await;
    assert!(!new.contains("migrat"), "a new database isn't migrated");
}

/// The months settled before the upgrade are answers once the server has started, by then and not
/// only at the first request.
#[tokio::test]
async fn a_start_makes_answers_of_the_months_settled_before() {
    const ITEM: &str = "0199aaaa-0000-7000-8000-000000000004";
    let older = Older::new().await;
    let settled = format!(
        "INSERT INTO category_groups (id, name, position, created_at) \
         VALUES ('{ITEM}', 'Home', 0, 1); \
         INSERT INTO categories (id, group_id, name, kind, position, created_at) \
         VALUES ('{ITEM}', '{ITEM}', 'Roof', 'expense', 0, 1); \
         INSERT INTO planned_items (id, name, category_id, amount_minor, currency, direction, \
         active, item_type, one_off_on, created_at, updated_at) VALUES ('{ITEM}', 'Roof', \
         '{ITEM}', 5000, 'USD', 'outflow', 1, 'one_off', '2026-01-20', 1, 1); \
         INSERT INTO planned_item_settlements (item_id, month, kind, settled_by_member, \
         settled_at) VALUES ('{ITEM}', '2026-01', 'paid', '{ALICE}', 7)"
    );
    older.server.execute(settled).await.unwrap();

    for _ in 0..2 {
        start(&older.dir).await;
        let store = Store::open(&database(&older.dir)).await.unwrap();
        let answers = store.bill_records().await.unwrap().answers;
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].answer.bill.on.to_string(), "2026-01-20");
        assert_eq!(answers[0].at.as_millisecond(), 7);
    }
}

/// A backup still copies it, as the way back from there starts with one.
#[tokio::test]
async fn a_newer_database_is_backed_up_as_it_is_and_refused_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    env(&dir);
    let server = LeftByVersion::create(&database(&dir), i64::MAX)
        .await
        .unwrap();
    server
        .execute(
            "CREATE TABLE later (id TEXT); INSERT INTO _sqlx_migrations (version, description, \
             success, checksum, execution_time) VALUES (9999, 'later', 1, x'00', 1)"
                .to_owned(),
        )
        .await
        .unwrap();
    let before = contents(&database(&dir)).await;
    let copies = tempfile::tempdir().unwrap();
    let dest = copies.path().join("copy.db");

    let done = run_in(&dir, &["backup", dest.to_str().unwrap()]).await;
    assert_eq!(done.code, ExitCode::SUCCESS);
    assert_same(&before, &contents(&dest).await, "copy");

    for args in [
        &["serve"][..],
        &["bootstrap-link"],
        &["recover-admin", "alice"],
        &["rebuild-net-worth"],
        &["replace-server-key"],
    ] {
        let refused = run_in(&dir, args).await;

        assert_eq!(refused.code, ExitCode::from(1), "{args:?}");
        for part in [
            "written by a newer coffer",
            "backup made before the upgrade",
        ] {
            assert!(refused.err.contains(part), "{args:?} says {part}");
        }
        assert_same(&before, &contents(&database(&dir)).await, "live");
        assert!(
            !dir.path().join("secret.key").exists(),
            "{args:?} made a key"
        );
    }
}
