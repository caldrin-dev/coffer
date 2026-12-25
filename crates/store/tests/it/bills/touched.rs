//! Every write that may change which payment paid which bill notes it for the matching, whoever
//! writes: triggers do it (migration 0052). A migration that rebuilds one of these tables drops its
//! triggers without a word, and a new column may matter to the matching, so both fail here.

use std::pin::Pin;
use std::sync::Arc;

use coffer_domain::bills::BillId;
use coffer_domain::identity::Actor;
use coffer_domain::money::{Currency, Money};
use coffer_domain::time::IanaZone;
use coffer_store::{BillAmountRecord, BillMatcher, Store, StoreError, StoreTx, WholeBill};
use jiff::civil::{Date, date};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};
use tempfile::TempDir;
use tokio::sync::Notify;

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

/// The same, of the tables whose writes come with each transaction, pause and word on an item.
const NOTED_TOO: [(&str, &str); 12] = [
    ("bill_item_answers", "DELETE"),
    ("bill_item_answers", "INSERT"),
    ("bill_item_answers", "UPDATE"),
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
const NOT_READ: [&str; 27] = [
    "assigned_at",
    "assigned_by_agent",
    "assigned_by_member",
    "assigned_by_rule",
    "assigned_by_system",
    "assignee_id",
    "began_as_hold",
    // Who bought never matters to a bill.
    "buyer",
    "buyer_key",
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

/// What becomes of a matching once it has written something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ends {
    /// It goes on for ever, until whoever commits goes away.
    Never,
    /// It can't be taken back.
    Fails,
    /// It is taken back, and the write goes on without it.
    TakenBack,
}

/// Keeps an amount for each item that was touched, and then ends as `ends` says.
#[derive(Debug)]
struct HalfDone {
    ends: Ends,
    wrote: Notify,
}

impl HalfDone {
    async fn go(&self, tx: &mut StoreTx) -> Result<(), StoreError> {
        let touched = tx.bills_touched().await?;
        tx.begin_bill_matching().await?;
        for item in touched.awake {
            let bill = BillId {
                item,
                on: date(2026, 11, 5),
            };
            let currency = Currency::parse("USD").unwrap();
            let amount = Money {
                minor_units: 1_000,
                currency,
            };
            tx.put_bill_amount(&BillAmountRecord { bill, amount })
                .await?;
        }
        assert_eq!(tx.bill_records().await?.amounts.len(), 1);
        self.wrote.notify_one();
        match self.ends {
            Ends::Never => std::future::pending().await,
            Ends::Fails => Err(StoreError::Invalid("half done")),
            Ends::TakenBack => tx.undo_bill_matching().await,
        }
    }
}

impl BillMatcher for HalfDone {
    fn match_touched<'t>(
        &'t self,
        tx: &'t mut StoreTx,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        Box::pin(self.go(tx))
    }

    fn day(&self, _zone: Option<&IanaZone>) -> Date {
        date(2026, 10, 15)
    }

    fn whole_bills<'t>(
        &'t self,
        _tx: &'t mut StoreTx,
        _day: Date,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<WholeBill>, StoreError>> + Send + 't>> {
        unreachable!("no agent writes here")
    }

    fn note_lowered<'t>(
        &'t self,
        _tx: &'t mut StoreTx,
        _agent: &'t Actor,
        _day: Date,
        _reached: coffer_store::ReachedBills,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        unreachable!("no agent writes here")
    }

    fn keep_whole<'t>(
        &'t self,
        _tx: &'t mut StoreTx,
        _agent: &'t Actor,
        _day: Date,
        _before: &'t [WholeBill],
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        unreachable!("no agent writes here")
    }
}

/// Whether the matching fails, is taken back or is left behind half-way by a request that goes
/// away, nothing it wrote stays, and the next writer has its turn.
#[tokio::test]
async fn nothing_is_committed_beside_half_a_matching() {
    for ends in [Ends::Never, Ends::Fails, Ends::TakenBack] {
        let world = world().await;
        let wrote = Notify::new();
        let matcher = Arc::new(HalfDone { ends, wrote });
        world.store.match_bills_with(matcher.clone());
        let mut tx = world.store.begin().await.unwrap();
        tx.insert_planned_item(world.new_item(one_off()))
            .await
            .unwrap();

        if ends == Ends::Never {
            tokio::select! {
                _ = tx.commit() => panic!("the matching never ends"),
                () = matcher.wrote.notified() => {}
            }
        } else {
            let is_taken_back = ends == Ends::TakenBack;
            assert_eq!(tx.commit().await.is_ok(), is_taken_back, "{ends:?}");
        }

        let mut next = world.store.begin().await.unwrap();
        let items = next.bill_item_ids().await.unwrap().rows;
        assert_eq!(items.len(), usize::from(ends == Ends::TakenBack));
        assert_eq!(next.bill_records().await.unwrap().amounts, [], "{ends:?}");
    }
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
