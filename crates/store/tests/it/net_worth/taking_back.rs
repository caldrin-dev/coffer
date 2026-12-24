//! Balances taken back from an account by an unbind: only the provider account's own, with
//! the daily rows left as a full rebuild would write them.

use std::fmt::Write as _;

use coffer_domain::accounts::{BalanceSource, ConnectionLabel};
use coffer_domain::identity::{DisplayName, Role, Username};
use coffer_domain::ids::{AccountId, MemberId, ProviderAccountId};
use coffer_store::{
    NewConnection, NewMember, ProviderAccountRecord, ProviderAccountUpsert, ReportedDays, Store,
};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use super::{at, dump, holding, oct, open, rebuild, snap, snapshot};
use crate::plan_tiers::migrations_up_to;

/// A provider account of a connection of its own, bound to `account`.
async fn feeder(store: &Store, name: &str, account: AccountId) -> ProviderAccountRecord {
    let mut tx = store.begin().await.unwrap();
    let owner = NewMember {
        id: MemberId::new(),
        username: Username::parse(name).unwrap(),
        display_name: DisplayName::parse("Alice").unwrap(),
        role: Role::Admin,
        created_at: at(),
    };
    let owner = tx.insert_member(owner).await.unwrap().id;
    let connection = NewConnection {
        provider: "testbank",
        label: ConnectionLabel::parse("Bank").unwrap(),
        owner,
        credentials: vec![1],
        created_at: at(),
    };
    let connection = tx.insert_connection(connection).await.unwrap().id;
    let reported = ProviderAccountUpsert {
        connection,
        provider_account_id: "acct-1".into(),
        name: "Everyday".into(),
        institution: None,
        currency_raw: "USD".into(),
        kind_hint: None,
        balance: None,
        seen_at: at(),
    };
    let feeder = tx.upsert_provider_account(reported).await.unwrap().id;
    let bound = tx.bind_provider_account(feeder, account).await.unwrap();
    tx.commit().await.unwrap();
    bound
}

async fn report(store: &Store, from: &ProviderAccountRecord, day: i8, minor: i64) {
    let account = from.account.unwrap();
    let balance = snapshot(account, oct(day), minor, BalanceSource::Sync);
    let mut tx = store.begin().await.unwrap();
    tx.upsert_reported_balance(balance, from.id, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn only_its_own_days_go_and_the_rows_are_a_rebuilds() {
    // With and without a balance before the first day taken.
    for before in [None, Some(oct(2))] {
        let (_dir, store) = open().await;
        let account = holding(&store, "USD").await;
        let own = feeder(&store, "alice", account).await;
        let other = feeder(&store, "bob", account).await;
        if let Some(day) = before {
            snap(&store, account, day, 50).await;
        }
        for day in [4, 5, 6, 7, 20] {
            report(&store, &own, day, 100 * i64::from(day)).await;
        }
        // Its days that someone else wrote over since aren't its own any more.
        report(&store, &other, 5, 1).await;
        snap(&store, account, oct(6), 2).await;
        rebuild(&store, oct(25)).await;

        let mut tx = store.begin().await.unwrap();
        let days = tx.take_back_balances(own.id, account).await.unwrap();
        tx.commit().await.unwrap();

        let expected = ReportedDays {
            own: 3,
            first_day: Some(oct(4)),
            last_day: Some(oct(20)),
            unattributed: 0,
        };
        assert_eq!(days, expected);
        let kept = store.kept_balances_for_tests(own.connection).await.unwrap();
        let kept: Vec<i64> = kept.into_iter().map(|(_, minor)| minor).collect();
        assert_eq!(kept, [400, 700, 2000]);
        let mut tx = store.begin().await.unwrap();
        for (day, still) in [(4, false), (5, true), (6, true), (7, false), (20, false)] {
            let there = tx.balance_on(account, oct(day)).await.unwrap().is_some();
            assert_eq!(there, still, "day {day}");
        }
        drop(tx);
        let rows = dump(&store).await;
        rebuild(&store, oct(25)).await;
        assert!(rows == dump(&store).await, "not what a rebuild writes");
    }
}

/// The other way round: what its sync wrote over is gone, so taking it back leaves the day
/// empty until a balance is reported or recorded for it again.
#[tokio::test]
async fn what_it_wrote_over_is_not_restored() {
    let (_dir, store) = open().await;
    let account = holding(&store, "USD").await;
    let own = feeder(&store, "alice", account).await;
    let other = feeder(&store, "bob", account).await;
    report(&store, &other, 5, 1).await;
    snap(&store, account, oct(6), 2).await;
    for day in [5, 6] {
        report(&store, &own, day, 100).await;
    }

    let mut tx = store.begin().await.unwrap();
    let days = tx.take_back_balances(own.id, account).await.unwrap();
    assert_eq!(days.own, 2);
    for (case, day) in [("another provider's", 5), ("a person's", 6)] {
        let there = tx.balance_on(account, oct(day)).await.unwrap().is_some();
        assert!(!there, "{case}");
    }
    tx.commit().await.unwrap();

    report(&store, &other, 5, 1).await;
    let mut tx = store.begin().await.unwrap();
    let again = tx.balance_on(account, oct(5)).await.unwrap();
    assert!(again.is_some(), "reported again");
}

/// Migration 0040 on a database with balances: whose each is where one provider account
/// feeds the account, and nobody's where two do.
#[tokio::test]
async fn the_migration_says_whose_a_balance_is_only_where_one_could_have_written_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    migrations_up_to(39).run(&pool).await.unwrap();
    let (alone, together) = (AccountId::new(), AccountId::new());
    let (one, two, three) = (
        ProviderAccountId::new(),
        ProviderAccountId::new(),
        ProviderAccountId::new(),
    );
    let bank = coffer_domain::ids::ConnectionId::new();
    let member = MemberId::new();
    let mut seed = format!(
        "INSERT INTO members (id, username, display_name, role, created_at) \
             VALUES ('{member}', 'alice', 'Alice', 'admin', 0); \
         INSERT INTO connections (id, provider, label, owner_id, status, created_at) \
             VALUES ('{bank}', 'simplefin', 'Bank', '{member}', 'active', 0);"
    );
    for account in [alone, together] {
        write!(
            seed,
            "INSERT INTO accounts (id, name, kind, currency, liquidity, liquidity_overridden, \
                 include_in_net_worth, include_in_forecast, created_at) \
                 VALUES ('{account}', 'Checking', 'checking', 'USD', 'cash', 0, 1, 1, 0); \
             INSERT INTO balance_snapshots (account_id, on_date, balance_minor, source, recorded_at) \
                 VALUES ('{account}', '2026-10-01', 5, 'manual', 0), \
                        ('{account}', '2026-10-02', 6, 'sync', 0), \
                        ('{account}', '2026-10-03', 7, 'sync', 0);"
        )
        .unwrap();
    }
    for (feeder, account) in [(one, alone), (two, together), (three, together)] {
        write!(
            seed,
            "INSERT INTO provider_accounts (id, connection_id, provider_account_id, name, \
                 currency_raw, account_id, first_seen_at, last_seen_at) \
                 VALUES ('{feeder}', '{bank}', '{feeder}', 'Feed', 'USD', '{account}', 0, 0);"
        )
        .unwrap();
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed))
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();

    let mut tx = store.begin().await.unwrap();
    for (case, feeder, account, own, unattributed) in [
        ("the only one", one, alone, 2, 0),
        ("one of two", two, together, 0, 2),
        ("the other of two", three, together, 0, 2),
    ] {
        let days = tx.reported_days(feeder, account).await.unwrap();
        assert_eq!((days.own, days.unattributed), (own, unattributed), "{case}");
    }
}
