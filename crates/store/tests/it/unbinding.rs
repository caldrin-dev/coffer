//! What migration 0040 says of the records stored before it, and what its index is for.

use coffer_domain::ids::{
    AccountId, ConnectionId, MemberId, ProviderAccountId, SourceRecordId, TransactionId,
};
use coffer_domain::money::Currency;
use coffer_store::Store;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

/// Every sync with a new record asks which transactions wait for one, under the write lock:
/// it reads the records that left one, never all of them.
#[tokio::test]
async fn what_waits_for_a_record_is_found_without_reading_every_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();

    let steps = store.explain_waiting_for_tests().await.unwrap();

    // `s` is what the queries call `transaction_sources` where they name it.
    let records = |step: &&String| {
        let mut words = step.split(' ').skip(1);
        matches!(words.next(), Some("s" | "there" | "transaction_sources"))
    };
    let read: Vec<&String> = steps.iter().filter(records).collect();
    assert!(!read.is_empty(), "no step reads the records: {steps:?}");
    for step in read {
        let whole = step.starts_with("SCAN")
            && !step.ends_with("INDEX transaction_sources_left_transaction_id");
        assert!(!whole, "every record is read: {steps:?}");
    }
}

/// Each hold a fetch leaves out while unbound asks what else was in the transaction it left,
/// under the write lock: only the records of that transaction are read.
#[tokio::test]
async fn what_left_with_a_record_is_found_through_the_transaction_it_left() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();

    let steps = store.explain_left_with_for_tests().await.unwrap();

    // `s` is what the queries call the other records, once in the first and twice in the second.
    let others: Vec<&String> = steps
        .iter()
        .filter(|step| step.split(' ').nth(1) == Some("s"))
        .collect();
    assert_eq!(others.len(), 3, "{steps:?}");
    for step in others {
        let by_transaction = step.starts_with("SEARCH")
            && (step.contains("INDEX transaction_sources_left_transaction_id (")
                || step.contains("INDEX transaction_sources_transaction_id ("));
        assert!(
            by_transaction,
            "read otherwise than by transaction: {steps:?}"
        );
    }
    assert!(
        !steps.iter().any(|step| step.starts_with("SCAN own")),
        "every record is read: {steps:?}"
    );
}

/// A record's amount was converted in the currency of the account it feeds, whatever the
/// provider says of its own account since. One that feeds none has only what that says.
#[tokio::test]
async fn the_migration_gives_each_record_the_currency_it_was_converted_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let (member, connection) = (MemberId::new(), ConnectionId::new());
    let (account, transaction) = (AccountId::new(), TransactionId::new());
    let [bound, euros, unknown] = [(); 3].map(|()| ProviderAccountId::new());
    let records = [(); 3].map(|()| SourceRecordId::new());
    let pool = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .foreign_keys(true),
    )
    .await
    .unwrap();
    migrations_up_to(39).run(&pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "
INSERT INTO members (id, username, display_name, role, created_at)
    VALUES ('{member}', 'alice', 'Alice', 'admin', 1);
INSERT INTO connections (id, provider, label, owner_id, status, created_at)
    VALUES ('{connection}', 'testbank', 'Bank', '{member}', 'active', 1);
INSERT INTO accounts (id, name, kind, currency, liquidity, liquidity_overridden,
        include_in_net_worth, include_in_forecast, created_at)
    VALUES ('{account}', 'Checking', 'checking', 'USD', 'cash', 0, 1, 1, 1);
INSERT INTO provider_accounts (id, connection_id, provider_account_id, name, currency_raw,
        account_id, first_seen_at, last_seen_at) VALUES
    ('{bound}', '{connection}', 'p-1', 'Bound', 'EUR', '{account}', 1, 1),
    ('{euros}', '{connection}', 'p-2', 'Held', 'EUR', NULL, 1, 1),
    ('{unknown}', '{connection}', 'p-3', 'Points', 'loyalty points', NULL, 1, 1);
INSERT INTO transactions (id, account_id, origin, posted_on, pending, amount_minor, currency,
        raw_description, payee_edited, review, flag_possible_duplicate, flag_source_removed,
        flag_split_mismatch, created_at, updated_at)
    VALUES ('{transaction}', '{account}', 'imported', '2026-10-02', 0, -300, 'USD', 'SHOP', 0,
        'unreviewed', 0, 0, 0, 1, 1);
INSERT INTO transaction_sources (id, connection_id, provider_account_ref, provider_txn_id,
        transaction_id, posted_on, amount_raw, amount_minor, description, pending, fingerprint,
        fingerprint_version, first_seen_at, last_seen_at) VALUES
    ('{}', '{connection}', '{bound}', 't-1', '{transaction}', '2026-10-02', '-3.00', -300,
        'SHOP', 0, 'f', 1, 1, 1),
    ('{}', '{connection}', '{euros}', 't-2', NULL, '2026-10-02', '-3.00', -300,
        'SHOP', 0, 'f', 1, 1, 1),
    ('{}', '{connection}', '{unknown}', 't-3', NULL, '2026-10-02', '-3.00', -300,
        'SHOP', 0, 'f', 1, 1, 1);
",
        records[0], records[1], records[2]
    )))
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let currency = |code| Some(Currency::parse(code).unwrap());
    let fed = tx.sources_of(transaction).await.unwrap();
    assert!(fed[0].currency == currency("USD"), "of a bound one");
    let held = tx.held_sources(euros).await.unwrap();
    assert!(held[0].currency == currency("EUR"), "of an unbound one");
    let held = tx.held_sources(unknown).await.unwrap();
    assert!(held[0].currency.is_none(), "of a text coffer doesn't know");
}
