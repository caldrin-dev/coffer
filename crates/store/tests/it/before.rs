//! What a write transaction reads of the state before it, on the connection kept for that.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::money::Currency;
use coffer_domain::plan::CurrencyThresholds;
use coffer_store::{Store, StoreTx};

async fn write(tx: &mut StoreTx, minor_units: i64) {
    let thresholds = CurrencyThresholds {
        auto_cover_minor: Some(minor_units),
    };
    let written = tx.put_thresholds(Currency::parse("USD").unwrap(), &thresholds);
    written.await.unwrap();
}

async fn read(tx: &mut StoreTx) -> Vec<Option<i64>> {
    let all = tx.thresholds().await.unwrap();
    all.values().map(|one| one.auto_cover_minor).collect()
}

/// As the store is opened to serve, and with a pool of one, which the write itself holds.
#[tokio::test]
async fn a_write_reads_what_stood_before_it() {
    for is_one_connection in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("coffer.db");
        let store = if is_one_connection {
            Store::open_with_one_connection_for_tests(&path).await
        } else {
            Store::open(&path).await
        };
        let store = store.unwrap();
        let mut stood = Vec::new();
        for minor_units in 1..4 {
            let mut tx = store.begin().await.unwrap();
            write(&mut tx, minor_units).await;

            let mut before = tx.before().await.unwrap();
            assert_eq!(read(&mut before).await, stood);
            assert_eq!(read(&mut tx).await, [Some(minor_units)]);
            before.commit().await.unwrap();

            tx.commit().await.unwrap();
            stood = vec![Some(minor_units)];
        }

        // One left behind, by a request that went away, keeps the next from nothing.
        let mut tx = store.begin().await.unwrap();
        write(&mut tx, 9).await;
        let mut left = tx.before().await.unwrap();
        assert_eq!(read(&mut left).await, stood);
        drop((tx, left));
        let mut tx = store.begin().await.unwrap();
        write(&mut tx, 4).await;
        assert_eq!(read(&mut tx.before().await.unwrap()).await, stood);
    }
}

#[tokio::test]
async fn the_state_before_is_only_read_and_only_by_a_write() {
    let (_dir, store) = crate::fresh::open().await;
    let tx = store.begin().await.unwrap();
    let mut before = tx.before().await.unwrap();
    let usd = Currency::parse("USD").unwrap();
    let nothing = CurrencyThresholds {
        auto_cover_minor: Some(1),
    };
    assert!(before.put_thresholds(usd, &nothing).await.is_err());

    let reads = store.begin_read().await.unwrap();
    assert!(reads.before().await.is_err());
}
