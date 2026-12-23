//! Up to when a provider account's history is complete: what migration 0042 starts from.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::{ConnectionId, MemberId, ProviderAccountId};
use coffer_store::Store;
use jiff::Timestamp;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

/// When an account was last applied says nothing of what it missed before, so an upgraded
/// household starts with nothing covered and nothing said to be missing.
#[tokio::test]
async fn the_migration_takes_no_account_for_covered() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let (member, connection) = (MemberId::new(), ConnectionId::new());
    let id = ProviderAccountId::new();
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    migrations_up_to(41).run(&pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "
INSERT INTO members (id, username, display_name, role, created_at)
    VALUES ('{member}', 'alice', 'Alice', 'admin', 1);
INSERT INTO connections (id, provider, label, owner_id, status, last_success_at, created_at)
    VALUES ('{connection}', 'simplefin', 'Family bank', '{member}', 'active', 2000, 1);
INSERT INTO provider_accounts (id, connection_id, provider_account_id, name, currency_raw,
        first_seen_at, last_seen_at, last_applied_at)
    VALUES ('{id}', '{connection}', 'ACT-1', 'Checking', 'USD', 1000, 3000, 2000);
"
    )))
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let account = store.get_provider_account(id).await.unwrap();
    let at = |millis| Timestamp::from_millisecond(millis).unwrap();
    assert_eq!(account.covered_to, None);
    assert_eq!(account.reached_to, None);
    assert_eq!(account.missing, None);
    assert_eq!(account.last_answered_at, at(3000), "seen last then");
    assert_eq!(account.last_applied_at, Some(at(2000)), "kept");
}
