use jiff::civil::date;
use jiff::tz::TimeZone;

use coffer_domain::sync::SyncRunStatus;

use super::CONNECTION_REMOVED;
use super::fetch::{Asked, days_before, window};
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
            let start = window(None, &[], now, &timezone, (max_days, 14))
                .0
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
    let at = |text: &str| text.parse::<jiff::Timestamp>().unwrap();
    let now = at("2026-10-31T12:00:00Z");
    for ahead in ["2027-03-01T00:00:00Z", "2026-10-31T12:00:01Z"].map(at) {
        assert_eq!(
            window(Some(ahead), &[], now, &TimeZone::UTC, (90, 14)),
            (date(2026, 8, 2), Asked::Whole)
        );
    }
}

/// The whole window when none succeeded in the last 20 hours or an account was first seen
/// since, else the overlap before the last one.
#[test]
fn window_rules() {
    let utc = TimeZone::UTC;
    let at = |text: &str| text.parse::<jiff::Timestamp>().unwrap();
    let now = at("2026-10-31T12:00:00Z");
    let asked = |whole, seen: &[_], zone| window(whole, seen, now, zone, (90, 14));
    let whole = (date(2026, 8, 2), Asked::Whole);
    assert_eq!(asked(None, &[], &utc), whole);
    let evening = at("2026-10-30T16:00:01Z");
    let recent = (date(2026, 10, 16), Asked::Recent);
    assert_eq!(asked(Some(evening), &[], &utc), recent);
    let just_due = at("2026-10-30T16:00:00Z");
    assert_eq!(asked(Some(just_due), &[], &utc), whole);
    // The day of the last whole window is the household's day.
    let auckland = TimeZone::get("Pacific/Auckland").unwrap();
    assert_eq!(
        asked(Some(evening), &[], &auckland),
        (date(2026, 10, 17), Asked::Recent)
    );
    let long_ago = at("2025-01-01T00:00:00Z");
    assert_eq!(asked(Some(long_ago), &[], &utc), whole);
    // Accounts that whole window held don't ask for another; one first seen since does.
    assert_eq!(asked(Some(evening), &[long_ago, evening], &utc), recent);
    let since = at("2026-10-31T06:00:00Z");
    assert_eq!(asked(Some(evening), &[long_ago, since], &utc), whole);
    let ahead = at("2027-03-01T00:00:00Z");
    assert_eq!(asked(Some(evening), &[ahead], &utc), recent);
    let today = date(2026, 10, 31);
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
