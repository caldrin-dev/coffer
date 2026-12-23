//! What migration 0043 says of the transactions entered by hand before it.

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_store::Store;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

/// They were never compared with what a bank reports. Their account tells so once; one that
/// has none, or was made since, has nothing to tell.
#[tokio::test]
async fn those_entered_before_the_migration_are_told_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let [with, without] = [(); 2].map(|()| AccountId::new());
    let [first, second, imported, alone] = [(); 4].map(|()| TransactionId::new());
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    migrations_up_to(42).run(&pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "
INSERT INTO accounts (id, name, kind, currency, liquidity, liquidity_overridden,
        include_in_net_worth, include_in_forecast, created_at) VALUES
    ('{with}', 'Checking', 'checking', 'USD', 'cash', 0, 1, 1, 1),
    ('{without}', 'Card', 'checking', 'USD', 'cash', 0, 1, 1, 1);
INSERT INTO transactions (id, account_id, origin, posted_on, pending, amount_minor, currency,
        raw_description, payee_edited, review, flag_possible_duplicate, flag_source_removed,
        flag_split_mismatch, created_at, updated_at) VALUES
    ('{first}', '{with}', 'manual', '2026-10-02', 0, -300, 'USD', 'SHOP', 0,
        'unreviewed', 0, 0, 0, 1, 1),
    ('{second}', '{with}', 'manual', '2026-10-03', 0, -400, 'USD', 'SHOP', 0,
        'unreviewed', 0, 0, 0, 1, 1),
    ('{imported}', '{with}', 'imported', '2026-10-02', 0, -300, 'USD', 'SHOP', 0,
        'unreviewed', 0, 0, 0, 1, 1),
    ('{alone}', '{without}', 'imported', '2026-10-02', 0, -300, 'USD', 'SHOP', 0,
        'unreviewed', 0, 0, 0, 1, 1);
"
    )))
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let mut told = tx.take_unasked(with).await.unwrap();
    told.sort_unstable();
    assert_eq!(told, [first, second], "the manual ones");
    assert_eq!(tx.take_unasked(with).await.unwrap(), [], "told twice");
    assert_eq!(tx.take_unasked(without).await.unwrap(), [], "none entered");
}
