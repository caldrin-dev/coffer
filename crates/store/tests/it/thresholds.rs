//! Each currency's thresholds: kept, replaced and put back to the default, and refused by the
//! schema out of range.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::money::Currency;
use coffer_domain::plan::{CurrencyThresholds, Thresholds};
use coffer_store::Store;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;
use tempfile::TempDir;

fn cur(code: &str) -> Currency {
    Currency::parse(code).unwrap()
}

fn auto_cover(minor_units: i64) -> CurrencyThresholds {
    CurrencyThresholds {
        auto_cover_minor: Some(minor_units),
    }
}

async fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    (dir, store)
}

#[tokio::test]
async fn thresholds_roundtrip_and_reset() {
    let (_dir, store) = open().await;
    assert_eq!(
        store.thresholds().await.unwrap(),
        Thresholds::new(),
        "none until one is set"
    );

    let mut tx = store.begin().await.unwrap();
    for (currency, minor_units) in [("USD", 5_000), ("EUR", 0)] {
        tx.put_thresholds(cur(currency), &auto_cover(minor_units))
            .await
            .unwrap();
    }
    let both = Thresholds::from([(cur("EUR"), auto_cover(0)), (cur("USD"), auto_cover(5_000))]);
    assert_eq!(
        tx.thresholds().await.unwrap(),
        both,
        "a transaction sees its own writes"
    );
    tx.commit().await.unwrap();
    assert_eq!(store.thresholds().await.unwrap(), both, "both read back");

    let mut tx = store.begin().await.unwrap();
    tx.put_thresholds(cur("USD"), &auto_cover(7_000))
        .await
        .unwrap();
    tx.put_thresholds(cur("EUR"), &CurrencyThresholds::default())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let replaced = Thresholds::from([(cur("USD"), auto_cover(7_000))]);
    assert_eq!(
        store.thresholds().await.unwrap(),
        replaced,
        "a second put replaces, and the default leaves no row"
    );

    let mut tx = store.begin().await.unwrap();
    tx.put_thresholds(cur("GBP"), &auto_cover(1)).await.unwrap();
    drop(tx);
    assert_eq!(
        store.thresholds().await.unwrap(),
        replaced,
        "a dropped transaction stores nothing"
    );
}

#[tokio::test]
async fn check_constraints_refuse_a_bad_threshold() {
    let (dir, store) = open().await;
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new().filename(dir.path().join("coffer.db")),
    )
    .await
    .unwrap();
    let insert = "INSERT INTO currency_thresholds (currency, auto_cover_minor) VALUES (?, ?)";
    for (case, currency, minor_units) in [
        ("below zero", "USD", -1_i64),
        ("above the largest amount", "USD", 1_000_000_000_000_001),
        ("a lowercase code", "usd", 1),
        ("a long code", "USDX", 1),
    ] {
        let result = sqlx::query(insert)
            .bind(currency)
            .bind(minor_units)
            .execute(&pool)
            .await;
        assert!(result.is_err(), "{case} is refused");
    }
    for (currency, minor_units) in [("EUR", None), ("USD", Some(1_000_000_000_000_000_i64))] {
        sqlx::query(insert)
            .bind(currency)
            .bind(minor_units)
            .execute(&pool)
            .await
            .unwrap();
    }
    pool.close().await;
    assert_eq!(
        store.thresholds().await.unwrap(),
        Thresholds::from([
            (cur("EUR"), CurrencyThresholds::default()),
            (cur("USD"), auto_cover(1_000_000_000_000_000)),
        ]),
        "the largest amount and a row with nothing set read back"
    );
}
