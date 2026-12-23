//! What a new `COFFER_TIMEZONE`, read at a restart, leaves alone: the days already recorded
//! and the pending records dated in the zone of before (spec §8.7).

use super::{World, reported, txn, world};
use axum::http::StatusCode;
use coffer_domain::ids::AccountId;
use coffer_server::sync::apply::Coverage;
use coffer_server::sync::dating::RecordInstants;
use coffer_server::sync::provider::ProviderTransaction;
use jiff::civil::date;
use jiff::tz::TimeZone;

const LOS_ANGELES: &str = "America/Los_Angeles";

impl World {
    /// As a restart with `COFFER_TIMEZONE` set to `zone`.
    fn restart_in(&mut self, zone: &str) {
        self.server.config.default_timezone = TimeZone::get(zone).unwrap();
        self.fake = self.server.use_fake_provider();
    }

    /// Syncs a window of `acct-1` from 2026-12-20 on that lists `records`.
    async fn sync_window(&self, records: Vec<ProviderTransaction>) {
        let mut data = reported("acct-1", "USD", None, records);
        data.coverage = Coverage::Window {
            start: date(2026, 12, 20),
        };
        self.sync_once(vec![data]).await;
    }

    async fn bound(&self) -> AccountId {
        let checking = self.account("Checking", "USD").await;
        let status = self.bind_through_api("acct-1", checking).await;
        assert_eq!(status, StatusCode::OK);
        checking
    }
}

/// A record dated by the instant `at`, which is when it posted, or was made while pending.
fn dated(id: &str, at: &str, pending: bool) -> ProviderTransaction {
    let mut one = txn(id, "-4.50");
    one.posted_on = None;
    one.pending = pending;
    one.instants = Some(RecordInstants {
        posted: Some(at.parse().unwrap()),
        transacted: None,
        pending,
    });
    one
}

/// The first of the month in UTC, the last of the one before in Los Angeles.
fn at_one_utc_on_the_first(id: &str) -> ProviderTransaction {
    dated(id, "2027-01-01T01:00:00Z", false)
}

/// The provider reports the same instant again after the server's default zone changed at a
/// restart: nothing moved, so the purchase stays in its month.
#[tokio::test]
async fn a_new_default_zone_moves_no_recorded_purchase() {
    let mut world = world().await;
    let feed = || vec![at_one_utc_on_the_first("t-1")];
    world.sync_window(feed()).await;
    let checking = world.bound().await;
    let before = world.transactions(checking).await;
    assert!(before[0].posted_on == date(2027, 1, 1), "dated in UTC");

    world.restart_in(LOS_ANGELES);
    world.sync_window(feed()).await;

    let after = world.transactions(checking).await;
    assert_eq!(after.len(), 1);
    assert!(
        after[0].posted_on == before[0].posted_on,
        "the purchase moved to another month"
    );
}

/// Records stored before each kept its zone take the default of the first start after the
/// upgrade, and later starts change nothing of it.
#[tokio::test]
async fn the_first_start_after_the_upgrade_settles_the_zone_of_earlier_records() {
    let mut world = world().await;
    let feed = || vec![at_one_utc_on_the_first("t-1")];
    world.sync_window(feed()).await;
    let checking = world.bound().await;
    // As migration 0044 leaves a record of before it.
    for sql in [
        "UPDATE transaction_sources SET dated_in = NULL, transacted_in = NULL \
         WHERE provider_txn_id = ?",
        "INSERT INTO earlier_records_zone (id) SELECT 1 WHERE ? = 't-1'",
    ] {
        let store = &world.server.store;
        store.execute_unchecked_for_tests(sql, "t-1").await.unwrap();
    }

    for zone in ["UTC", LOS_ANGELES] {
        world.restart_in(zone);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        coffer_server::cli::serve_with(world.server.app_state(), listener, async {})
            .await
            .unwrap();
    }
    world.sync_window(feed()).await;

    let after = world.transactions(checking).await;
    assert_eq!(after.len(), 1);
    assert!(
        after[0].posted_on == date(2027, 1, 1),
        "the purchase moved to another month"
    );
    let settled = world.audit_actions("household.earlier_zone").await;
    assert_eq!(settled.len(), 1, "settled once");
}

/// The window now starts at midnight in the new zone, hours after the pending record, so its
/// absence says nothing, as after a change in the settings.
#[tokio::test]
async fn a_new_default_zone_drops_no_pending_record_before_the_window() {
    let mut world = world().await;
    let pending = dated("p-1", "2026-12-20T01:00:00Z", true);
    world.sync_window(vec![pending]).await;
    let checking = world.bound().await;

    world.restart_in(LOS_ANGELES);
    let later = dated("t-2", "2027-01-05T20:00:00Z", false);
    world.sync_window(vec![later]).await;

    let kept = world.transactions(checking).await;
    assert!(
        kept.iter().any(|one| one.pending),
        "the pending purchase was dropped"
    );
}
