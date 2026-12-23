//! Up to which day a provider account's bank was heard from: what migration 0042 reads from
//! the data of an older version.

use coffer_domain::ids::{ConnectionId, MemberId, ProviderAccountId, SourceRecordId};
use coffer_store::Store;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

/// A provider account of version 0041, and the day it should be taken as heard from.
struct Case {
    name: &'static str,
    provider: &'static str,
    first_seen: &'static str,
    /// The day of the last balance, if any.
    balance_on: Option<&'static str>,
    /// The days its records are posted.
    posted: &'static [&'static str],
    heard_to: Option<&'static str>,
}

const LAST_SEEN: &str = "2026-10-31";

const CASES: &[Case] = &[
    Case {
        name: "a bank broken for weeks: its balance is old, a record is newer",
        provider: "simplefin",
        first_seen: "2026-05-01",
        balance_on: Some("2026-09-20"),
        posted: &["2026-09-19", "2026-09-22", "2026-08-01"],
        heard_to: Some("2026-09-22"),
    },
    Case {
        name: "a working bank whose balance is newer than any record",
        provider: "simplefin",
        first_seen: "2026-05-01",
        balance_on: Some("2026-10-30"),
        posted: &["2026-10-02"],
        heard_to: Some("2026-10-30"),
    },
    Case {
        name: "records and no balance",
        provider: "simplefin",
        first_seen: "2026-05-01",
        balance_on: None,
        posted: &["2026-10-02"],
        heard_to: Some("2026-10-02"),
    },
    Case {
        name: "nothing dated: the day it was last seen",
        provider: "simplefin",
        first_seen: "2026-05-01",
        balance_on: None,
        posted: &[],
        heard_to: Some(LAST_SEEN),
    },
    Case {
        name: "a balance dated after the last sync",
        provider: "simplefin",
        first_seen: "2026-05-01",
        balance_on: Some("2099-01-01"),
        posted: &["2026-10-02"],
        heard_to: Some(LAST_SEEN),
    },
    Case {
        name: "a balance from before the first window",
        provider: "simplefin",
        first_seen: "2026-05-01",
        balance_on: Some("2020-01-01"),
        posted: &[],
        heard_to: Some("2026-02-02"),
    },
    Case {
        name: "a provider with a cursor",
        provider: "plaid",
        first_seen: "2026-05-01",
        balance_on: Some("2026-10-30"),
        posted: &["2026-10-02"],
        heard_to: None,
    },
];

/// The upgrade takes each account as heard from up to the newest day stored for it, says of
/// none that days are missing, and leaves every connection due a whole window.
#[tokio::test]
async fn the_upgrade_reads_from_the_data_when_each_bank_was_heard_from() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    migrations_up_to(41).run(&pool).await.unwrap();
    let member = MemberId::new();
    let mut filled = format!(
        "INSERT INTO members (id, username, display_name, role, created_at)
             VALUES ('{member}', 'alice', 'Alice', 'admin', 1);"
    );
    let mut added = Vec::new();
    for case in CASES {
        let (connection, id) = (ConnectionId::new(), ProviderAccountId::new());
        let provider = case.provider;
        let (raw, on) = match case.balance_on {
            Some(day) => ("'1.00'", format!("'{day}'")),
            None => ("NULL", "NULL".to_owned()),
        };
        filled.push_str(&format!(
            "
INSERT INTO connections (id, provider, label, owner_id, status, last_success_at, created_at)
    VALUES ('{connection}', '{provider}', 'Family bank', '{member}', 'active', 2000, 1);
INSERT INTO provider_accounts (id, connection_id, provider_account_id, name, currency_raw,
        last_balance_raw, last_balance_on, first_seen_at, last_seen_at, last_applied_at)
    VALUES ('{id}', '{connection}', 'ACT-1', 'Checking', 'USD', {raw}, {on},
        unixepoch('{}') * 1000, unixepoch('{LAST_SEEN}') * 1000, 2000);",
            case.first_seen
        ));
        for day in case.posted {
            let source = SourceRecordId::new();
            filled.push_str(&format!(
                "
INSERT INTO transaction_sources (id, provider_account_ref, connection_id, provider_txn_id,
        fingerprint, fingerprint_version, first_seen_at, last_seen_at, posted_on, amount_minor,
        amount_raw, description, pending)
    VALUES ('{source}', '{id}', '{connection}', '{day}', 'made-up', 1, 1, 2, '{day}', -100,
        '-1.00', 'Shop', 0);"
            ));
        }
        added.push((case, connection, id));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(filled))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    for (case, connection, id) in added {
        let account = store.get_provider_account(id).await.unwrap();
        let heard_to = case.heard_to.map(|day| day.parse().unwrap());
        assert_eq!(account.heard_to, heard_to, "{}", case.name);
        assert_eq!(account.missing, [], "{}", case.name);
        let connection = store.get_connection(connection).await.unwrap();
        assert_eq!(connection.whole_window_at, None, "{}", case.name);
    }
}
