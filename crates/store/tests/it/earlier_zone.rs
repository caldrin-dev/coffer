//! The zone of the records stored before each kept its own: what migration 0044 asks for.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::{ConnectionId, MemberId, ProviderAccountId, SourceRecordId};
use coffer_domain::time::IanaZone;
use coffer_store::Store;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

/// What two starts, the second in another zone, leave as the zone of earlier records in a
/// database upgraded with one record dated in `dated_in`, an SQL value.
async fn settled_with(dated_in: &str) -> ([bool; 2], Option<IanaZone>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let (member, connection) = (MemberId::new(), ConnectionId::new());
    let (feed, record) = (ProviderAccountId::new(), SourceRecordId::new());
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    migrations_up_to(43).run(&pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "
INSERT INTO members (id, username, display_name, role, created_at)
    VALUES ('{member}', 'alice', 'Alice', 'admin', 1);
INSERT INTO connections (id, provider, label, owner_id, status, created_at)
    VALUES ('{connection}', 'testbank', 'Bank', '{member}', 'active', 1);
INSERT INTO provider_accounts (id, connection_id, provider_account_id, name, currency_raw,
        account_id, first_seen_at, last_seen_at)
    VALUES ('{feed}', '{connection}', 'p-1', 'Held', 'USD', NULL, 1, 1);
INSERT INTO transaction_sources (id, connection_id, provider_account_ref, provider_txn_id,
        transaction_id, posted_on, amount_raw, amount_minor, description, pending, fingerprint,
        fingerprint_version, first_seen_at, last_seen_at, dated_in, transacted_in)
    VALUES ('{record}', '{connection}', '{feed}', 't-1', NULL, '2026-10-02', '-3.00', -300,
        'SHOP', 0, 'f', 1, 1, 1, {dated_in}, {dated_in});
"
    )))
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let mut settled = [false; 2];
    for (settled, zone) in settled.iter_mut().zip(["Asia/Tokyo", "UTC"]) {
        let mut tx = store.begin().await.unwrap();
        let zone = IanaZone::parse(zone).unwrap();
        *settled = tx.settle_earlier_zone(&zone).await.unwrap();
        tx.commit().await.unwrap();
    }
    let mut tx = store.begin().await.unwrap();
    let held = tx.held_sources(feed).await.unwrap();
    assert_eq!(held.len(), 1);
    assert!(held[0].replaces.is_none(), "no name was kept before");
    (settled, tx.earlier_zone().await.unwrap())
}

#[tokio::test]
async fn an_upgraded_record_with_no_zone_takes_the_first_one_settled() {
    let (settled, zone) = settled_with("NULL").await;
    assert_eq!(settled, [true, false]);
    assert_eq!(zone, IanaZone::parse("Asia/Tokyo").ok());
}

#[tokio::test]
async fn a_database_whose_records_all_have_a_zone_needs_none() {
    let (settled, zone) = settled_with("'Europe/Paris'").await;
    assert_eq!(settled, [false, false]);
    assert!(zone.is_none());
}
