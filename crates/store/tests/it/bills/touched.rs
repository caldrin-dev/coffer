//! Every write that may change which payment paid which bill notes it for the matching, whoever
//! writes: triggers do it (migration 0052). A migration that rebuilds one of these tables drops its
//! triggers without a word, and a new column may matter to the matching, so both fail here.

use std::pin::Pin;
use std::sync::Arc;

use coffer_store::{BillMatcher, Store, StoreError, StoreTx};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};
use tempfile::TempDir;

use crate::plan::{one_off, world};

/// What notes something in `bills_to_match`: each table with the writes that do.
const NOTED: [(&str, &str); 24] = [
    ("accounts", "UPDATE"),
    ("bill_amounts", "DELETE"),
    ("bill_amounts", "INSERT"),
    ("bill_amounts", "UPDATE"),
    ("bill_answers", "DELETE"),
    ("bill_answers", "INSERT"),
    ("bill_answers", "UPDATE"),
    ("bill_names", "DELETE"),
    ("bill_names", "INSERT"),
    ("bill_names", "UPDATE"),
    ("bill_payments", "DELETE"),
    ("bill_payments", "INSERT"),
    ("bill_payments", "UPDATE"),
    ("bill_refusals", "DELETE"),
    ("bill_refusals", "INSERT"),
    ("bill_refusals", "UPDATE"),
    ("bills_first_matching", "DELETE"),
    // Its versions and schedules are only ever added.
    ("planned_item_schedules", "INSERT"),
    ("planned_item_versions", "INSERT"),
    ("planned_items", "DELETE"),
    ("planned_items", "INSERT"),
    ("planned_items", "UPDATE"),
    ("transfer_links", "DELETE"),
    ("transfer_links", "INSERT"),
];

/// The same, of the tables whose writes come with each transaction and pause.
const NOTED_TOO: [(&str, &str); 9] = [
    ("planned_item_pauses", "DELETE"),
    ("planned_item_pauses", "INSERT"),
    ("planned_item_pauses", "UPDATE"),
    ("transaction_splits", "DELETE"),
    ("transaction_splits", "INSERT"),
    ("transaction_splits", "UPDATE"),
    ("transactions", "INSERT"),
    // As a payment, and as the other leg of one.
    ("transactions", "UPDATE"),
    ("transactions", "UPDATE"),
];

/// The columns of a transaction that the matching doesn't read: a change of one notes nothing.
const NOT_READ: [&str; 26] = [
    "assigned_at",
    "assigned_by_agent",
    "assigned_by_member",
    "assigned_by_rule",
    "assigned_by_system",
    "assignee_id",
    "began_as_hold",
    "categorized_at",
    "categorized_by_agent",
    "categorized_by_member",
    "categorized_by_rule",
    "categorized_by_system",
    "created_at",
    "flag_split_mismatch",
    "id",
    "memo",
    "notes",
    "origin",
    // A payee somebody edited is never read: `imported_payee` is.
    "payee",
    "payee_edited",
    "review",
    "reviewed_at",
    "reviewed_by_agent",
    "reviewed_by_member",
    "transacted_on",
    "updated_at",
];

/// Writes something and then can't take it back.
#[derive(Debug)]
struct HalfDone;

impl BillMatcher for HalfDone {
    fn match_touched<'t>(
        &'t self,
        _: &'t mut StoreTx,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        Box::pin(async { Err(StoreError::Invalid("half done")) })
    }
}

#[tokio::test]
async fn nothing_is_committed_beside_half_a_matching() {
    let world = world().await;
    world.store.match_bills_with(Arc::new(HalfDone));
    let mut tx = world.store.begin().await.unwrap();
    tx.insert_planned_item(world.new_item(one_off()))
        .await
        .unwrap();

    assert!(tx.commit().await.is_err());

    let mut tx = world.store.begin().await.unwrap();
    assert_eq!(tx.bill_item_ids().await.unwrap().rows, []);
}

async fn database() -> (TempDir, SqlitePool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    drop(Store::open(&path).await.unwrap());
    let options = SqliteConnectOptions::new().filename(&path);
    (dir, SqlitePool::connect_with(options).await.unwrap())
}

#[tokio::test]
async fn every_table_the_matching_reads_notes_its_writes() {
    let (_dir, pool) = database().await;
    let triggers: Vec<(String, String)> = sqlx::query_as(
        "SELECT tbl_name, sql FROM sqlite_master \
         WHERE type = 'trigger' AND sql LIKE '%INTO bills_to_match%'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut noted: Vec<(String, String)> = triggers
        .into_iter()
        .map(|(table, sql)| {
            let after = sql.split(" AFTER ").nth(1);
            // A trigger of an update of some columns has its AFTER on a line of its own.
            let after = after.or_else(|| sql.split("AFTER ").nth(1)).unwrap();
            let write = after.split_whitespace().next().unwrap().to_owned();
            (table, write)
        })
        .collect();
    noted.sort();

    let mut expected: Vec<(String, String)> = NOTED
        .iter()
        .chain(&NOTED_TOO)
        .map(|(table, write)| ((*table).to_owned(), (*write).to_owned()))
        .collect();
    expected.sort();
    assert_eq!(noted, expected);
}

#[tokio::test]
async fn every_column_of_a_transaction_is_noted_or_known_not_to_matter() {
    let (_dir, pool) = database().await;
    let sql: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE name = 'bills_touched_by_transaction_change'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('transactions')")
            .fetch_all(&pool)
            .await
            .unwrap();

    let unknown: Vec<&String> = columns
        .iter()
        .filter(|column| {
            let compared = ["<>", "IS NOT"].map(|differs| format!("NEW.{column} {differs} OLD."));
            let noted = compared.iter().any(|one| sql.contains(one));
            noted == NOT_READ.contains(&column.as_str())
        })
        .collect();

    assert!(
        unknown.is_empty(),
        "decide whether a change is noted: {unknown:?}"
    );
}
