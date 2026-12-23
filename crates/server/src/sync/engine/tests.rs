use jiff::civil::date;
use jiff::tz::TimeZone;

use coffer_domain::sync::SyncRunStatus;

use super::CONNECTION_REMOVED;
use super::fetch::{days_before, window_start};
use super::results::{AccountOutcome, Totals, joined_errors, outcome};
use crate::sync::apply::ApplyReport;

/// A run whose connection is removed after some accounts were applied
/// is partial and says so; one removed before any is failed.
#[test]
fn removal_mid_run_outcomes() {
    let mut totals = Totals::default();
    assert_eq!(
        outcome(&totals, true, false),
        (SyncRunStatus::Failed, CONNECTION_REMOVED.to_owned())
    );
    totals.add(&AccountOutcome::Applied(ApplyReport {
        created: 2,
        ..ApplyReport::default()
    }));
    totals.add(&AccountOutcome::ConnectionRemoved);
    let (status, detail) = outcome(&totals, true, false);
    assert_eq!(status, SyncRunStatus::Partial);
    assert_eq!(
        detail,
        "1 account, 0 with errors; 2 created, 0 attached, 0 updated, 0 deleted, 0 held, \
         0 skipped; the connection is removed"
    );
    assert_eq!(outcome(&totals, false, false).0, SyncRunStatus::Succeeded);
    assert_eq!(outcome(&totals, false, true).0, SyncRunStatus::Partial);
    totals.add(&AccountOutcome::Failed {
        refetch: false,
        passed: 0,
    });
    assert!(
        totals
            .detail(false)
            .starts_with("2 accounts, 1 with errors;"),
        "more than one account is plural"
    );
}

/// A store that cannot read the connection says nothing about whether it was
/// removed: the failure is the outcome, with or without a record to apply.
#[tokio::test]
async fn a_store_failure_is_no_removal_in_a_one_by_one_apply() {
    use coffer_domain::time::Clock as _;
    use coffer_store::ProviderAccountUpsert;

    use super::released::OneByOne;
    use crate::sync::SyncError;
    use crate::sync::apply::NormalizedTransaction;
    use crate::sync::provider::ProviderKind;
    use crate::testkit::TestServer;

    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
    let connection = server
        .seed_connection(ProviderKind::Plaid, "Plaid bank", member, "{}")
        .await;
    let now = server.clock.now();
    let mut tx = server.store.begin().await.unwrap();
    let row = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection,
            provider_account_id: "acct".into(),
            name: "acct".into(),
            institution: None,
            currency_raw: "USD".into(),
            kind_hint: None,
            balance: None,
            seen_at: now,
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    server
        .store
        .execute_unchecked_for_tests(
            "UPDATE connections SET status = 'unreadable' WHERE id = ?",
            &connection.to_string(),
        )
        .await
        .unwrap();
    let one = NormalizedTransaction {
        provider_id: "one".into(),
        posted_on: date(2027, 1, 10),
        date_reported: true,
        transacted_on: None,
        amount_minor: -100,
        amount_raw: "1".into(),
        description: "SHOP".into(),
        payee: None,
        memo: None,
        pending: false,
        replaces_provider_id: None,
        dating: None,
    };

    for transactions in [vec![one], Vec::new()] {
        let outcome = server
            .sync
            .apply_one_by_one(OneByOne {
                connection,
                provider_account: row.id,
                transactions,
                removed: Vec::new(),
                skipped: 0,
                balance: None,
                now,
            })
            .await;
        assert!(matches!(outcome, Err(SyncError::Store(_))));
    }
}

/// An unbind that commits between two records of a one-by-one apply: those before it were
/// taken back, those after it are held, and binding again gives each its transaction. The two
/// take turns, since the store has one connection left and gives it to whoever asked first.
#[tokio::test]
async fn an_unbind_between_two_records_of_a_one_by_one_apply_loses_none() {
    use coffer_domain::accounts::AccountKind;
    use coffer_domain::identity::{Actor, Role, Via};
    use coffer_domain::money::Currency;
    use coffer_domain::time::Clock as _;
    use coffer_store::ProviderAccountUpsert;

    use super::released::OneByOne;
    use crate::ledger::accounts::NewAccountInput;
    use crate::sync::provider::ProviderKind;
    use crate::testkit::TestServer;

    /// The connections of the store's pool.
    const CONNECTIONS: usize = 10;
    const RECORDS: u32 = 6;

    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(crate::testkit::session_of(member)),
    };
    let checking = NewAccountInput {
        name: "Checking".into(),
        kind: AccountKind::Checking,
        currency: Currency::parse("USD").unwrap(),
        liquidity: None,
        include_in_net_worth: Some(true),
        include_in_forecast: Some(true),
        belongs_to: None,
        beneficiary: None,
        opening_balance: None,
    };
    let ledger = server.app_state().ledger;
    let account = ledger.create_account(&alice, checking, None).await;
    let account = account.unwrap().id;
    let connection = server
        .seed_connection(ProviderKind::Plaid, "Plaid bank", member, "{}")
        .await;
    let now = server.clock.now();
    let mut tx = server.store.begin().await.unwrap();
    let feed = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection,
            provider_account_id: "acct".into(),
            name: "acct".into(),
            institution: None,
            currency_raw: "USD".into(),
            kind_hint: None,
            balance: None,
            seen_at: now,
        })
        .await
        .unwrap()
        .id;
    tx.commit().await.unwrap();
    server.sync.bind(&alice, feed, account).await.unwrap();
    let job = OneByOne {
        connection,
        provider_account: feed,
        transactions: (1..=RECORDS).map(purchase).collect(),
        removed: Vec::new(),
        skipped: 0,
        balance: None,
        now,
    };
    let mut others = Vec::new();
    for _ in 1..CONNECTIONS {
        others.push(server.store.begin_read().await.unwrap());
    }

    // Looking first takes the turn before the first record.
    let looked_at_then_unbound = async {
        server.sync.unbind_preview(&alice, feed).await?;
        server.sync.unbind(&alice, feed, account).await
    };
    let (applied, unbound) = tokio::join!(
        Box::pin(server.sync.apply_one_by_one(job)),
        Box::pin(looked_at_then_unbound),
    );

    drop(others);
    let AccountOutcome::Applied(report) = applied.unwrap() else {
        panic!("a record failed");
    };
    let taken_back = unbound.unwrap().transactions_deleted;
    assert!(report.created > 0, "the unbind came before every record");
    assert!(report.held > 0, "the unbind came after every record");
    assert_eq!(report.created + report.held, RECORDS);
    assert_eq!(taken_back, report.created, "one it made stayed");
    let mut tx = server.store.begin_read().await.unwrap();
    let held = tx.held_sources(feed).await.unwrap();
    assert_eq!(held.len(), RECORDS as usize, "a record is lost");
    let made = tx.transactions_fed_by(feed).await.unwrap();
    assert_eq!(made.len(), 0, "one is still in the account");
    drop(tx);

    server.sync.bind(&alice, feed, account).await.unwrap();

    let mut tx = server.store.begin_read().await.unwrap();
    let held = tx.held_sources(feed).await.unwrap();
    assert_eq!(held.len(), 0, "one is still held");
    let made = tx.transactions_fed_by(feed).await.unwrap();
    assert_eq!(made.len(), RECORDS as usize, "one transaction each");
}

/// A purchase no other `index` looks like.
fn purchase(index: u32) -> crate::sync::apply::NormalizedTransaction {
    crate::sync::apply::NormalizedTransaction {
        provider_id: format!("record {index}"),
        posted_on: date(2026, 10, 5),
        date_reported: true,
        transacted_on: None,
        amount_minor: -100 * i64::from(index),
        amount_raw: format!("-{index}"),
        description: format!("SHOP {index}"),
        payee: None,
        memo: None,
        pending: false,
        replaces_provider_id: None,
        dating: None,
    }
}

/// The bridge refuses a window of more than 90 days. In every time zone,
/// at every moment of a day, the first window of `SimpleFin` starts less
/// than 90 days before the request. The last second of a day is the worst
/// case: the window starts at midnight, and a clock change inside the
/// window makes its days longer than 24 hours.
#[test]
fn simplefin_first_window_is_within_the_bridge_limit_in_every_time_zone() {
    use crate::egress::{Egress, HostAllowList};
    use crate::sync::provider::{FetchMode, Provider as _};
    use crate::sync::simplefin::SimpleFin;

    let FetchMode::Window { max_days, .. } =
        SimpleFin::new(Egress::for_tests(), HostAllowList::none())
            .capabilities()
            .mode
    else {
        panic!("SimpleFin must fetch by window");
    };
    let first: jiff::Timestamp = "2026-06-01T00:00:00Z".parse().unwrap();
    let mut worst = 0;
    for name in jiff::tz::db().available() {
        let timezone = TimeZone::get(name.as_str()).unwrap();
        for day in 0..800 {
            let midnight = first
                .to_zoned_datetime(timezone.clone())
                .date()
                .checked_add(jiff::Span::new().days(day + 1))
                .unwrap()
                .to_zoned_datetime(timezone.clone())
                .unwrap();
            let now = midnight
                .timestamp()
                .checked_sub(jiff::Span::new().seconds(1))
                .unwrap();
            let today = now.to_zoned_datetime(timezone.clone()).date();
            let start = window_start(&[], None, today, &timezone, max_days, 14)
                .to_zoned_datetime(timezone.clone())
                .unwrap()
                .timestamp();
            worst = worst.max(now.as_second() - start.as_second());
        }
    }
    assert!(
        worst < 90 * 24 * 60 * 60,
        "the first window must start less than 90 days before the request in every time zone"
    );
}

/// A time later than today came from a clock that ran ahead. It is unknown,
/// so the window is the maximum one: neither after today, which the bridge
/// refuses, nor only today, which skips records posted late.
#[test]
fn a_time_in_the_future_gives_the_maximum_window() {
    let utc = TimeZone::UTC;
    let today = date(2026, 10, 31);
    let earliest = date(2026, 8, 2);
    let ahead: jiff::Timestamp = "2027-03-01T00:00:00Z".parse().unwrap();
    assert_eq!(
        window_start(&[], Some(ahead), today, &utc, 90, 14),
        earliest
    );
    assert_eq!(
        window_start(&[(ahead, Some(ahead))], None, today, &utc, 90, 14),
        earliest
    );
    let tomorrow: jiff::Timestamp = "2026-11-01T12:00:00Z".parse().unwrap();
    assert_eq!(
        window_start(&[], Some(tomorrow), today, &utc, 90, 14),
        earliest
    );
}

#[test]
fn window_rules() {
    let utc = TimeZone::UTC;
    let today = date(2026, 10, 31);
    assert_eq!(
        window_start(&[], None, today, &utc, 90, 14),
        date(2026, 8, 2)
    );
    let yesterday: jiff::Timestamp = "2026-10-30T23:00:00Z".parse().unwrap();
    assert_eq!(
        window_start(&[], Some(yesterday), today, &utc, 90, 14),
        date(2026, 10, 16)
    );
    // The day of the last success is the household's day.
    let auckland = TimeZone::get("Pacific/Auckland").unwrap();
    assert_eq!(
        window_start(&[], Some(yesterday), today, &auckland, 90, 14),
        date(2026, 10, 17)
    );
    let long_ago: jiff::Timestamp = "2025-01-01T00:00:00Z".parse().unwrap();
    assert_eq!(
        window_start(&[], Some(long_ago), today, &utc, 90, 14),
        date(2026, 8, 2),
        "clamped after a long gap"
    );
    // With accounts seen within the window, the one applied longest ago
    // decides, and one never applied gets the maximum window.
    let week_ago: jiff::Timestamp = "2026-10-24T12:00:00Z".parse().unwrap();
    assert_eq!(
        window_start(
            &[(yesterday, Some(yesterday)), (yesterday, Some(week_ago))],
            Some(yesterday),
            today,
            &utc,
            90,
            14
        ),
        date(2026, 10, 10)
    );
    assert_eq!(
        window_start(
            &[(yesterday, Some(yesterday)), (yesterday, None)],
            Some(yesterday),
            today,
            &utc,
            90,
            14
        ),
        date(2026, 8, 2)
    );
    assert_eq!(
        window_start(
            &[(yesterday, Some(long_ago))],
            Some(yesterday),
            today,
            &utc,
            90,
            14
        ),
        date(2026, 8, 2),
        "clamped for an account applied long ago"
    );
    // An account left out of recent answers still counts, so its missing
    // days are fetched when it returns; one not seen within the window
    // (a closed bank account) does not hold every fetch at the maximum.
    let month_ago: jiff::Timestamp = "2026-10-01T12:00:00Z".parse().unwrap();
    assert_eq!(
        window_start(
            &[(yesterday, Some(yesterday)), (month_ago, Some(month_ago))],
            Some(yesterday),
            today,
            &utc,
            90,
            14
        ),
        date(2026, 9, 17)
    );
    assert_eq!(
        window_start(&[(long_ago, None)], Some(yesterday), today, &utc, 90, 14),
        date(2026, 10, 16),
        "an account not seen within the window is left out"
    );
    assert_eq!(days_before(today, -3), today);
    assert_eq!(days_before(today, i64::MAX), jiff::civil::Date::MIN);
}

#[test]
fn connection_errors_join_sanitized() {
    assert_eq!(joined_errors(&[]), None);
    assert_eq!(joined_errors(&["\u{7}".into()]), None);
    assert_eq!(
        joined_errors(&["a https://u:p@h.example".into(), "b".into()]).as_deref(),
        Some("a https://***@h.example; b")
    );
    let long = joined_errors(&["x".repeat(400), "y".repeat(400)]).unwrap();
    assert_eq!(long.chars().count(), 500);
}

/// Redaction sees the whole error: user information whose `@` lies far into
/// the text is still removed, wherever the shown part ends.
#[test]
fn user_information_is_redacted_however_late_its_at_sign() {
    let error = format!("https://user:hunter2{}@host/x", "a".repeat(2_500));
    let shown = joined_errors(&[error]).unwrap();
    assert!(!shown.contains("hunter2"));
    assert!(!shown.contains("user:"));
}

/// A released account's balance goes through the same day rule as any other:
/// a future day is kept as the run's today.
#[tokio::test]
async fn a_released_feed_keeps_a_future_balance_as_today() {
    use coffer_domain::money::Currency;
    use coffer_domain::time::Clock as _;
    use coffer_store::ProviderAccountUpsert;

    use super::ReportedBalance;
    use super::released::OneByOne;
    use crate::sync::provider::ProviderKind;
    use crate::testkit::TestServer;

    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
    let connection = server
        .seed_connection(ProviderKind::Plaid, "Plaid bank", member, "{}")
        .await;
    server
        .clock
        .set("2027-01-11T12:00:00Z".parse::<jiff::Timestamp>().unwrap());
    let now = server.clock.now();
    let mut tx = server.store.begin().await.unwrap();
    let feed = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection,
            provider_account_id: "feed".into(),
            name: "feed".into(),
            institution: None,
            currency_raw: "USD".into(),
            kind_hint: None,
            balance: None,
            seen_at: now,
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();

    server
        .sync
        .apply_one_by_one(OneByOne {
            connection,
            provider_account: feed.id,
            transactions: Vec::new(),
            removed: Vec::new(),
            skipped: 0,
            balance: Some(ReportedBalance {
                on: date(2099, 1, 1),
                balance_minor: 500,
                currency: Currency::parse("USD").unwrap(),
            }),
            now,
        })
        .await
        .unwrap();

    assert_eq!(
        server
            .store
            .kept_balances_for_tests(connection)
            .await
            .unwrap(),
        [("2027-01-11".to_owned(), 500)]
    );
}
