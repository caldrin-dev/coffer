//! A provider that stopped updating goes on giving the balance it last knew. It must not
//! replace a later one of that day, while a feed just bound is believed at once (spec §8.6).

use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{AccountId, ConnectionId};
use coffer_domain::money::DecimalAmount;
use coffer_server::sync::provider::{ProviderAccountData, ProviderBalance, ProviderKind};
use coffer_store::{ProviderAccountUpsert, RawBalance};
use jiff::SignedDuration;
use jiff::civil::{Date, date};

use super::kept_balances::{FEED, balance_of, bound_in_auckland, choose};
use super::{PLAINTEXT, World, reported, world};

impl World {
    /// An account bound to the feed, which has reported 500.00 today.
    async fn stalling_feed(&self) -> AccountId {
        let target = self.account("Checking", "USD").await;
        self.report(0, "500.00", "USD").await;
        self.bind_feed(target).await;
        target
    }

    /// Whether the account's newest balance is `row`; an amount never reaches a message.
    async fn newest_is(&self, target: AccountId, row: &(String, i64, String)) -> bool {
        self.history(target).await.first() == Some(row)
    }

    /// Another connection, whose feed can give the same account its balance.
    pub(super) async fn other_connection(&self) -> ConnectionId {
        self.server
            .seed_connection(
                ProviderKind::SimpleFin,
                "Other",
                self.alice.member,
                PLAINTEXT,
            )
            .await
    }

    /// A sync of `connection` reporting `value`, true at `hour` today (UTC).
    async fn say(&mut self, connection: ConnectionId, hour: i8, value: &str) {
        self.connection = connection;
        let today = self.today();
        let at = format!("{today}T{hour:02}:00:00Z");
        self.sync_once(vec![told_at(&at, today, value)]).await;
    }
}

fn told_at(at: &str, on: Date, value: &str) -> ProviderAccountData {
    let mut data = reported(FEED, "USD", Some(AccountKind::Checking), Vec::new());
    data.balance = Some(ProviderBalance {
        on,
        at: Some(at.parse().unwrap()),
        amount: DecimalAmount::parse(value).unwrap(),
    });
    data
}

/// A world whose clock stands at 20:00 (UTC), so that every hour before it has passed.
async fn evening() -> World {
    let world = world().await;
    let evening = format!("{}T20:00:00Z", world.today());
    world.server.clock.set(evening.parse().unwrap());
    world
}

/// The bind already gave the account this balance, so even the first sync after it repeats.
#[tokio::test]
async fn a_repeated_report_leaves_a_balance_entered_by_hand() {
    let world = world().await;
    let target = world.stalling_feed().await;
    world.manual(target, world.today(), 30_000).await;

    for _ in 0..2 {
        world.report(0, "500.00", "USD").await;
        assert!(world.newest_is(target, &world.manual_row(0, 30_000)).await);
    }

    // Something new is the bank's word on the day again.
    world.report(0, "510.00", "USD").await;
    assert!(world.newest_is(target, &world.sync_row(0, 51_000)).await);
}

/// The same amount at a later instant is the bank speaking again, and so is another amount
/// at the same instant: neither is a repeat.
#[tokio::test]
async fn only_the_same_amount_at_the_same_instant_is_a_repeat() {
    for (case, hour, value, minor) in [
        ("a later instant", 7, "500.00", 50_000),
        ("another amount", 6, "510.00", 51_000),
    ] {
        let mut world = evening().await;
        let bank = world.connection;
        let target = world.account("Checking", "USD").await;
        world.say(bank, 6, "500.00").await;
        world.bind_feed(target).await;
        world.manual(target, world.today(), 30_000).await;

        world.say(bank, 6, "500.00").await;
        let by_hand = world.manual_row(0, 30_000);
        assert!(world.newest_is(target, &by_hand).await, "{case}");

        world.say(bank, hour, value).await;
        let from_bank = world.sync_row(0, minor);
        assert!(world.newest_is(target, &from_bank).await, "{case}");
    }
}

/// One provider knows the day at 18:00, the other stopped at 06:00. Whichever is heard
/// first, whenever the stopped one is bound, and however often they repeat, 18:00 stands.
#[tokio::test]
async fn the_latest_instant_wins_whatever_order_the_providers_sync_in() {
    for stopped_first in [true, false] {
        for bound_late in [true, false] {
            let case = format!("stopped first: {stopped_first}, bound late: {bound_late}");
            let mut world = evening().await;
            let target = world.account("Checking", "USD").await;
            let going_on = world.connection;
            let stopped = world.other_connection().await;
            // Both are known since yesterday; only what they say of today differs.
            for connection in [going_on, stopped] {
                world.connection = connection;
                world.report(1, "1.00", "USD").await;
                if connection == going_on || !bound_late {
                    world.bind_feed(target).await;
                }
            }
            let mut said = [(going_on, 18, "300.00"), (stopped, 6, "500.00")];
            if stopped_first {
                said.reverse();
            }
            for (connection, hour, value) in said {
                world.say(connection, hour, value).await;
            }
            if bound_late {
                world.connection = stopped;
                world.bind_feed(target).await;
            }
            for (connection, hour, value) in [said[1], said[0], said[1]] {
                world.say(connection, hour, value).await;
                let latest = world.sync_row(0, 30_000);
                assert!(world.newest_is(target, &latest).await, "{case}");
            }
        }
    }
}

/// A balance entered by hand keeps the instant of the report it replaced: another
/// provider's older one, first heard only now, is not news.
#[tokio::test]
async fn an_older_instant_never_undoes_a_balance_entered_by_hand() {
    let mut world = evening().await;
    let target = world.account("Checking", "USD").await;
    let (first, late) = (world.connection, world.other_connection().await);
    for connection in [first, late] {
        world.connection = connection;
        world.report(1, "1.00", "USD").await;
        world.bind_feed(target).await;
    }
    world.say(first, 12, "300.00").await;
    world.manual(target, world.today(), 40_000).await;

    world.say(late, 6, "500.00").await;
    assert!(world.newest_is(target, &world.manual_row(0, 40_000)).await);

    world.say(late, 13, "510.00").await;
    assert!(world.newest_is(target, &world.sync_row(0, 51_000)).await);
}

/// An instant that has yet to come can't hold the day against what is said after it.
#[tokio::test]
async fn an_instant_ahead_never_holds_the_day() {
    let mut world = evening().await;
    let target = world.account("Checking", "USD").await;
    let (ahead, other) = (world.connection, world.other_connection().await);
    let ahead_of_time = || told_at("2099-01-01T00:00:00Z", date(2099, 1, 1), "500.00");
    world.sync_once(vec![ahead_of_time()]).await;
    world.bind_feed(target).await;
    world.sync_once(vec![ahead_of_time()]).await;
    world.connection = other;
    world.report(1, "1.00", "USD").await;
    world.bind_feed(target).await;
    world.server.clock.advance(SignedDuration::from_hours(2));
    world.say(other, 21, "300.00").await;
    assert!(world.newest_is(target, &world.sync_row(0, 30_000)).await);

    world.connection = ahead;
    world.sync_once(vec![ahead_of_time()]).await;

    assert!(world.newest_is(target, &world.sync_row(0, 30_000)).await);
}

/// A bind over a balance entered by hand leaves it, and the first sync after it is believed,
/// whether the account is new to the feed or had it before. After that a repeat is one.
#[tokio::test]
async fn a_feed_just_bound_is_believed_once() {
    let world = world().await;
    let first = world.stalling_feed().await;
    let second = world.account("Savings", "USD").await;
    for (case, account) in [("the same account", first), ("another account", second)] {
        world.manual(account, world.today(), 30_000).await;
        world.unbind_feed().await.unwrap();
        world.bind_feed(account).await;
        let by_hand = world.manual_row(0, 30_000);
        assert!(world.newest_is(account, &by_hand).await, "{case}");

        world.report(0, "500.00", "USD").await;
        let from_bank = world.sync_row(0, 50_000);
        assert!(world.newest_is(account, &from_bank).await, "{case}");

        world.manual(account, world.today(), 30_000).await;
        world.report(0, "500.00", "USD").await;
        assert!(world.newest_is(account, &by_hand).await, "{case}");
    }
}

/// A sync that stored its report and failed before writing the balance leaves the amount
/// kept before it. The bind brings that one in, so the report itself is still news, even
/// over a balance entered by hand meanwhile.
#[tokio::test]
async fn a_report_the_bind_did_not_bring_in_is_still_news() {
    for by_hand in [false, true] {
        let world = world().await;
        let target = world.account("Checking", "USD").await;
        world.report(0, "500.00", "USD").await;
        let feed = world.provider_account(FEED).await;
        let mut tx = world.server.store.begin().await.unwrap();
        tx.upsert_provider_account(ProviderAccountUpsert {
            connection: feed.connection,
            provider_account_id: feed.provider_account_id,
            name: feed.name,
            institution: feed.institution,
            currency_raw: feed.currency_raw,
            kind_hint: feed.kind_hint,
            balance: Some(RawBalance {
                on: world.today(),
                at: None,
                amount_raw: "300.00".into(),
            }),
            seen_at: world.now(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        world.bind_feed(target).await;
        assert!(world.newest_is(target, &world.sync_row(0, 50_000)).await);
        if by_hand {
            world.manual(target, world.today(), 40_000).await;
        }

        world.report(0, "300.00", "USD").await;

        let reported = world.sync_row(0, 30_000);
        assert!(
            world.newest_is(target, &reported).await,
            "by hand: {by_hand}"
        );
    }
}

/// After the zone moved back, a repeated report leaves another provider's balance on the
/// day that is now tomorrow.
#[tokio::test]
async fn a_repeated_report_leaves_the_others_balance_past_today() {
    let (nov_2, nov_3) = (date(2026, 11, 2), date(2026, 11, 3));
    let (mut world, target) = bound_in_auckland(&[(nov_2, "500.00")]).await;
    let stopped = world.connection;
    world.connection = world.other_connection().await;
    world
        .sync_once(vec![balance_of(FEED, "USD", nov_3, "300.00")])
        .await;
    world.bind_feed(target).await;
    world.connection = stopped;
    choose(&world, "America/Los_Angeles").await;

    world
        .sync_once(vec![balance_of(FEED, "USD", nov_2, "500.00")])
        .await;

    let others = (nov_3.to_string(), 30_000, "sync".to_owned());
    assert!(world.newest_is(target, &others).await);
}
