//! A bank gives an account a new id, and whole sync runs go on (spec §8.4): the old provider
//! account is unbound with its history kept, the new one is bound to the same account.

mod side_by_side;

use std::sync::Arc;

use coffer_domain::ids::AccountId;
use coffer_domain::sync::SyncRunStatus;
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::Coverage;
use coffer_server::sync::connections::UnbindHistory;
use coffer_server::sync::provider::{
    Capabilities, FetchMode, FetchResult, Provider, ProviderTransaction,
};
use coffer_server::testkit::{FakeProvider, TestServer};
use jiff::SignedDuration;

use super::{World, fetched, provider_account, txn, world, world_on};

/// The kinds of provider there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// Lists every record of a window of days.
    Window,
    /// Sends the changes since a cursor.
    Cursor,
}

struct Bank {
    world: World,
    account: AccountId,
    by: By,
    runs: u32,
}

/// A purchase a day, from `oldest` to `latest` days ago, each of an amount of its own.
fn daily(bank: &Bank, prefix: &str, oldest: i64, latest: i64) -> Vec<ProviderTransaction> {
    let day = |ago: i64| {
        let on = bank.world.days_ago(ago);
        let since = (on - jiff::civil::date(2020, 1, 1)).get_days();
        let value = format!("-{}.{:02}", 10 + since % 40, since % 90);
        txn(&format!("{prefix}-{on}"), on, &value)
    };
    (latest..=oldest).rev().map(day).collect()
}

impl Bank {
    async fn new(by: By) -> Self {
        let world = match by {
            By::Window => world().await,
            By::Cursor => {
                let fake = Arc::new(FakeProvider::with_capabilities(Capabilities {
                    pending: true,
                    mode: FetchMode::Cursor,
                    min_interval: SignedDuration::from_hours(1),
                    min_scheduled_interval: SignedDuration::from_hours(2),
                    daily_budget: 16,
                }));
                let mut server = TestServer::new().await;
                server.use_provider(Arc::clone(&fake) as Arc<dyn Provider>);
                world_on(server, fake).await
            }
        };
        let account = world.account("Checking", "USD").await;
        world.bound("acct-1", "USD", account).await;
        Self {
            world,
            account,
            by,
            runs: 0,
        }
    }

    fn a_day_later(&self) {
        let clock = &self.world.server.clock;
        clock.advance(SignedDuration::from_hours(24));
    }

    /// A run in which the bank lists its account `id` alone, with `records`; one that sends
    /// changes withdraws `removed` of the account it listed before too.
    async fn syncs(&mut self, id: &str, records: Vec<ProviderTransaction>, removed: &[String]) {
        let start = self.world.days_ago(88);
        let mut accounts = vec![provider_account(id, "USD", start, records)];
        if self.by == By::Cursor {
            accounts[0].coverage = Coverage::Delta;
            if !removed.is_empty() {
                let mut old = provider_account("acct-1", "USD", start, Vec::new());
                old.coverage = Coverage::Delta;
                old.removed = removed.to_vec();
                accounts.push(old);
            }
        }
        self.runs += 1;
        let cursor = (self.by == By::Cursor).then(|| format!("cursor-{}", self.runs));
        let answer = FetchResult {
            cursor,
            ..fetched(accounts)
        };
        self.world.fake.push(Ok(answer));
        let ended = self.world.sync().await;
        assert_eq!(ended.status, SyncRunStatus::Succeeded, "{:?}", self.by);
    }

    async fn replace(&self) {
        let old = self.world.provider_account("acct-1").await.id;
        let new = self.world.provider_account("acct-2").await.id;
        let (syncs, alice) = (&self.world.server.sync, &self.world.alice);
        let kept = syncs.unbind_with(alice, old, self.account, UnbindHistory::Keep);
        kept.await.unwrap();
        syncs.bind(alice, new, self.account).await.unwrap();
    }

    /// How many transactions there are, how many are asked about and how many lost their record.
    async fn counts(&self) -> (usize, usize, usize) {
        let all = self.world.transactions(self.account).await;
        let with = |flag| all.iter().filter(|one| one.flags.contains(&flag)).count();
        (
            all.len(),
            with(TransactionFlag::PossibleDuplicate),
            with(TransactionFlag::SourceRemoved),
        )
    }
}

/// 121 days of history, then the last 88 days again under the new id: each purchase counts once
/// after the binding, and so do those of the next days, whether the provider lists a window or
/// sends changes.
#[tokio::test]
async fn history_goes_on_under_the_new_account_id() {
    for by in [By::Window, By::Cursor] {
        let mut bank = Bank::new(by).await;
        let first = daily(&bank, "old", 60, 0);
        bank.syncs("acct-1", first, &[]).await;
        for _ in 0..60 {
            bank.a_day_later();
        }
        let second = daily(&bank, "old", 74, 0);
        bank.syncs("acct-1", second, &[]).await;
        assert_eq!(bank.counts().await, (121, 0, 0), "{by:?}");

        bank.a_day_later();
        let again = daily(&bank, "new", 88, 0);
        bank.syncs("acct-2", again, &[]).await;
        assert_eq!(bank.counts().await, (121, 0, 0), "held, {by:?}");
        bank.replace().await;
        assert_eq!(bank.counts().await, (122, 0, 0), "bound, {by:?}");

        for days in 1..4 {
            bank.a_day_later();
            let listed = match by {
                By::Window => daily(&bank, "new", 14, 0),
                By::Cursor => daily(&bank, "new", 0, 0),
            };
            // A bank that sends changes may withdraw all it said under the old id.
            let old = daily(&bank, "old", 60, 10).into_iter();
            let old: Vec<String> = old.map(|one| one.provider_id).collect();
            bank.syncs("acct-2", listed, &old).await;
            assert_eq!(bank.counts().await, (122 + days, 0, 0), "{by:?}");
        }
    }
}

/// The new id lists nothing before it is bound: its first records come with the first sync after.
#[tokio::test]
async fn the_first_records_of_the_new_id_come_after_the_binding() {
    for by in [By::Window, By::Cursor] {
        let mut bank = Bank::new(by).await;
        let old = daily(&bank, "old", 60, 0);
        bank.syncs("acct-1", old, &[]).await;
        bank.a_day_later();
        bank.syncs("acct-2", Vec::new(), &[]).await;
        bank.replace().await;
        assert_eq!(bank.counts().await, (61, 0, 0), "{by:?}");

        let again = daily(&bank, "new", 61, 0);
        bank.syncs("acct-2", again, &[]).await;
        assert_eq!(bank.counts().await, (62, 0, 0), "{by:?}");
    }
}
