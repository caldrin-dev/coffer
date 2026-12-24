//! A bank that lists by windows leaves out a posted record it listed before and lists the same
//! purchase under a new id (spec §8.4, M8). Every case goes through whole sync runs.

mod beside;
mod covered;
mod renamed;
mod returned;

use std::collections::BTreeSet;

use super::{World, fetched, provider_account, txn, world};
use coffer_domain::ids::{AccountId, ConnectionId, TransactionId};
use coffer_domain::sync::SyncRunStatus;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::Notes;
use coffer_server::ledger::LedgerError;
use coffer_server::sync::apply::Coverage;
use coffer_server::sync::provider::{ProviderKind, ProviderTransaction};
use coffer_store::{TransactionRecord, UserFieldChanges};
use jiff::SignedDuration;

/// A bank whose account `acct-1` feeds `account`.
struct Bank {
    world: World,
    account: AccountId,
}

impl Bank {
    async fn new() -> Self {
        let bank = Self::unbound().await;
        let account = bank.account;
        bank.world.bound("acct-1", "USD", account).await;
        bank
    }

    /// Nothing the bank lists reaches `account` until it is bound.
    async fn unbound() -> Self {
        let world = world().await;
        let account = world.account("Checking", "USD").await;
        Self { world, account }
    }

    async fn bind(&self) {
        let feed = self.world.provider_account("acct-1").await.id;
        let syncs = &self.world.server.sync;
        let bound = syncs.bind(&self.world.alice, feed, self.account).await;
        bound.unwrap();
    }

    async fn unbind(&self) {
        let feed = self.world.provider_account("acct-1").await.id;
        let syncs = &self.world.server.sync;
        let unbound = syncs.unbind(&self.world.alice, feed, self.account).await;
        unbound.unwrap();
    }

    /// Another connection, the world's from now on, whose account `feed` is bound to
    /// `account` too.
    async fn also_fed_by(&mut self, kind: ProviderKind, feed: &str) -> ConnectionId {
        let member = self.world.alice.member;
        let server = &self.world.server;
        let other = server.seed_connection(kind, "Other", member, "https://o");
        self.world.connection = other.await;
        self.world.bound(feed, "USD", self.account).await;
        self.world.connection
    }

    /// The bank lists `records` for the last `days` days, a day later than it last did.
    async fn lists_since(&self, days: i64, records: &[ProviderTransaction]) {
        self.world
            .server
            .clock
            .advance(SignedDuration::from_hours(24));
        self.lists_as("acct-1", days, records).await;
    }

    /// The same for its account `feed`, on the day it is.
    async fn lists_as(&self, feed: &str, days: i64, records: &[ProviderTransaction]) {
        let ended = self.answers(feed, days, records).await;
        assert_eq!(ended, SyncRunStatus::Succeeded);
    }

    /// The same, and how the run ended.
    async fn answers(
        &self,
        feed: &str,
        days: i64,
        records: &[ProviderTransaction],
    ) -> SyncRunStatus {
        let start = self.world.days_ago(days);
        let listed = provider_account(feed, "USD", start, records.to_vec());
        self.world.fake.push(Ok(fetched(vec![listed])));
        self.world.sync().await.status
    }

    async fn lists(&self, records: &[ProviderTransaction]) {
        self.lists_since(88, records).await;
    }

    async fn all(&self) -> Vec<TransactionRecord> {
        self.world.transactions(self.account).await
    }

    /// The pairs asked about.
    async fn questions(&self) -> BTreeSet<(TransactionId, TransactionId)> {
        let all = self.all().await.into_iter();
        all.flat_map(|one| {
            let others = one.duplicate_candidates.clone().into_iter();
            others.map(move |other| (one.id.max(other), one.id.min(other)))
        })
        .collect()
    }

    /// How many transactions count, and how many questions are open about them.
    async fn counts(&self) -> (usize, usize) {
        (self.all().await.len(), self.questions().await.len())
    }

    /// The transaction holding the record the bank calls `id`.
    async fn holding(&self, id: &str) -> TransactionRecord {
        let all = self.all().await.into_iter();
        let mut holding = all.filter(|one| {
            one.sources
                .iter()
                .any(|record| record.provider_txn_id == id)
        });
        let found = holding.next().unwrap();
        assert!(holding.next().is_none(), "a record is in one transaction");
        found
    }

    async fn note(&self, transaction: TransactionId) {
        let mut tx = self.world.server.store.begin().await.unwrap();
        let changes = UserFieldChanges {
            notes: Some(Some(Notes::parse("birthday").unwrap())),
            ..UserFieldChanges::new(self.world.server.clock.now())
        };
        tx.update_user_fields(transaction, changes).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn merge(
        &self,
        target: TransactionId,
        duplicate: TransactionId,
    ) -> Result<(), LedgerError> {
        let ledger = self.world.server.app_state().ledger;
        let merged = ledger.merge(&self.world.alice, target, duplicate, false);
        merged.await.map(|_| ())
    }

    /// A person takes the record the bank calls `id` out of its transaction.
    async fn unmerge(&self, id: &str) {
        let from = self.holding(id).await;
        let mut sources = from.sources.iter();
        let source = sources.find(|one| one.provider_txn_id == id).unwrap().id;
        let ledger = self.world.server.app_state().ledger;
        let parted = ledger.unmerge(&self.world.alice, from.id, source, None);
        parted.await.unwrap();
    }

    async fn dismiss(&self, one: &TransactionRecord) {
        let ledger = self.world.server.app_state().ledger;
        ledger
            .dismiss_duplicate(&self.world.alice, one.id, &one.duplicate_candidates)
            .await
            .unwrap();
    }
}

fn worded(id: &str, day: jiff::civil::Date, value: &str, words: &str) -> ProviderTransaction {
    ProviderTransaction {
        description: words.into(),
        ..txn(id, day, value)
    }
}

/// `count` purchases, one a day from the day before yesterday back, no two alike, called
/// `prefix-<n>`.
fn history(bank: &Bank, count: i64, prefix: &str) -> Vec<ProviderTransaction> {
    let names = ["BAKERY", "GROCER", "PHARMACY", "BOOKSHOP", "CINEMA"];
    (0..count)
        .map(|n| {
            let name = names[usize::try_from(n).unwrap() % names.len()];
            let day = bank.world.days_ago(2 + n % 80);
            let value = format!("-{}.50", 10 + n);
            worded(&format!("{prefix}-{n}"), day, &value, name)
        })
        .collect()
}

#[tokio::test]
async fn a_posted_record_listed_under_a_new_id_is_asked_about_once() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (2, 1), "both count, and it asks");
    let asked = bank.holding("p-2").await;
    assert_eq!(
        asked.duplicate_candidates,
        [bank.holding("p-1").await.id],
        "the new one is asked about"
    );
    for _ in 0..3 {
        bank.lists(&[txn("p-2", day, "-42.10")]).await;
        assert_eq!(bank.counts().await, (2, 1), "listed again as it was");
    }
}

#[tokio::test]
async fn one_purchase_is_what_a_person_can_answer() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    let first = bank.holding("p-1").await;
    bank.note(first.id).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (2, 1));
    let second = bank.holding("p-2").await;
    bank.merge(first.id, second.id).await.unwrap();
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (1, 0));
    assert!(bank.holding("p-2").await.notes.is_some(), "the note stays");
}

#[tokio::test]
async fn two_purchases_is_what_a_person_can_answer() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    bank.dismiss(&bank.holding("p-2").await).await;
    for _ in 0..2 {
        bank.lists(&[txn("p-2", day, "-42.10")]).await;
        assert_eq!(bank.counts().await, (2, 0), "answered");
    }
    // The answer is about those two: a third id is another question, and only one.
    bank.lists(&[txn("p-3", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (3, 1), "a third id");
}

#[tokio::test]
async fn a_second_purchase_beside_the_first_is_never_asked_about() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-3.00")]).await;
    bank.lists(&[txn("p-1", day, "-3.00"), txn("p-2", day, "-3.00")])
        .await;
    assert_eq!(bank.counts().await, (2, 0));
    // The bank leaves out the first one later: they were listed side by side.
    bank.lists(&[txn("p-2", day, "-3.00")]).await;
    assert_eq!(bank.counts().await, (2, 0));
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    assert!(
        matches!(bank.merge(one, other).await, Err(LedgerError::Invalid(_))),
        "two the bank listed side by side stay two"
    );
}

#[tokio::test]
async fn an_answer_that_lists_less_removes_nothing_and_asks_nothing() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-3.00"), txn("p-2", day, "-8.00")])
        .await;
    bank.lists(&[txn("p-2", day, "-8.00")]).await;
    assert_eq!(bank.counts().await, (2, 0));
    bank.lists(&[]).await;
    assert_eq!(bank.counts().await, (2, 0));
}

#[tokio::test]
async fn the_first_one_listed_again_beside_the_new_one_ends_the_question() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (2, 1));
    let both = [txn("p-1", day, "-42.10"), txn("p-2", day, "-42.10")];
    bank.lists(&both).await;
    assert_eq!(bank.counts().await, (2, 0), "the bank lists two");
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (2, 0), "and has said so");
}

#[tokio::test]
async fn the_new_one_listed_again_beside_the_first_ends_the_question() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (2, 1), "never listed together yet");
    bank.lists(&[txn("p-1", day, "-42.10"), txn("p-2", day, "-42.10")])
        .await;
    assert_eq!(bank.counts().await, (2, 0));
}

#[tokio::test]
async fn the_first_day_of_the_window_is_asked_about_too() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    // Each answer comes a day later, so by then it is seven days ago, and the window starts there.
    bank.lists_since(7, &[txn("p-2", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (2, 1));
}

#[tokio::test]
async fn another_day_or_other_words_are_asked_about() {
    for (case, days, words) in [
        ("a day later", 4, "COFFEE SHOP PURCHASE"),
        ("other words", 5, "CARD PAYMENT HARBOR"),
    ] {
        let bank = Bank::new().await;
        let (day, new_day) = (bank.world.days_ago(5), bank.world.days_ago(days));
        bank.lists(&[txn("p-1", day, "-42.10")]).await;
        bank.lists(&[worded("p-2", new_day, "-42.10", words)]).await;
        assert_eq!(bank.counts().await, (2, 1), "{case}");
    }
}

#[tokio::test]
async fn each_purchase_of_one_amount_is_in_one_question() {
    let bank = Bank::new().await;
    let days: Vec<_> = (5..8).map(|ago| bank.world.days_ago(ago)).collect();
    let coffees = |prefix: &str| -> Vec<_> {
        let days = days.iter().enumerate();
        days.map(|(n, day)| txn(&format!("{prefix}-{n}"), *day, "-3.00"))
            .collect()
    };
    bank.lists(&coffees("old")).await;
    bank.lists(&coffees("new")).await;
    assert_eq!(bank.counts().await, (6, 3));
    for n in 0..3 {
        let new = bank.holding(&format!("new-{n}")).await;
        let old = bank.holding(&format!("old-{n}")).await;
        assert_eq!(new.duplicate_candidates, [old.id], "coffee {n}, by its day");
    }
    // The next day's coffee is none of them: each had its question.
    let mut next = coffees("new");
    next.push(txn("next", bank.world.days_ago(4), "-3.00"));
    bank.lists(&next).await;
    assert_eq!(bank.counts().await, (7, 3), "the next day's");
}

/// 264 purchases are three a day over the 88 days a whole window goes back.
#[tokio::test]
async fn a_bank_that_renames_everything_asks_nothing_and_counts_nothing_twice() {
    let bank = Bank::new().await;
    let (old, mut new) = (history(&bank, 264, "old"), history(&bank, 264, "new"));
    bank.lists(&old).await;
    let before: BTreeSet<TransactionId> = bank.all().await.iter().map(|one| one.id).collect();
    let noted = bank.holding("old-0").await.id;
    bank.note(noted).await;
    new.push(worded("today", bank.world.today(), "-9.99", "FLORIST"));
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (265, 0), "only today's is new");
    let after: BTreeSet<TransactionId> = bank.all().await.iter().map(|one| one.id).collect();
    assert!(
        before.is_subset(&after),
        "each stays the transaction it was"
    );
    let kept = bank.holding("new-0").await;
    assert_eq!(kept.id, noted, "what a person wrote stays with it");
    assert_eq!(kept.sources.len(), 2, "both ids are kept");
    // Its old ids listed again are records it knows.
    bank.lists(&old).await;
    assert_eq!(bank.counts().await, (265, 0), "the old ids again");
}

/// A sync within the day reads the last days only: the next whole window brings the rest.
#[tokio::test]
async fn a_rename_seen_in_two_windows_asks_nothing() {
    let bank = Bank::new().await;
    let (old, new) = (history(&bank, 60, "old"), history(&bank, 60, "new"));
    bank.lists(&old).await;
    // By then the fifteenth is 18 days ago, and the next one is from before the window.
    bank.lists_since(18, &new[..15]).await;
    assert_eq!(bank.counts().await, (60, 0), "the last days");
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (60, 0), "the rest");
}

#[tokio::test]
async fn a_few_renamed_or_some_kept_are_asked_about_one_by_one() {
    for (case, count, kept) in [("four renamed", 4, 0), ("one id kept", 8, 1)] {
        let bank = Bank::new().await;
        let (old, new) = (history(&bank, count, "old"), history(&bank, count, "new"));
        bank.lists(&old).await;
        let listed: Vec<_> = old.iter().take(kept).chain(&new[kept..]).cloned().collect();
        bank.lists(&listed).await;
        let renamed = new.len() - kept;
        assert_eq!(
            bank.counts().await,
            (new.len() + renamed, renamed),
            "{case}"
        );
    }
}

#[tokio::test]
async fn a_second_alike_purchase_among_renamed_ones_is_asked_about() {
    let bank = Bank::new().await;
    let (old, mut new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    let mut second = new[0].clone();
    second.provider_id = "second".into();
    new.push(second);
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (10, 1), "one of the two is new money");
}

#[tokio::test]
async fn renamed_while_unbound_is_asked_about_by_the_bind() {
    let world = world().await;
    let account = world.account("Checking", "USD").await;
    let bank = Bank { world, account };
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    let feed = bank.world.provider_account("acct-1").await.id;
    let syncs = &bank.world.server.sync;
    syncs.bind(&bank.world.alice, feed, account).await.unwrap();
    assert_eq!(bank.counts().await, (2, 1));
}

#[tokio::test]
async fn another_providers_record_leaves_the_question_open() {
    let mut bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    let server = &bank.world.server;
    let member = bank.world.alice.member;
    bank.world.connection = server
        .seed_connection(ProviderKind::SimpleFin, "Other", member, "https://o")
        .await;
    bank.world.bound("acct-2", "USD", bank.account).await;
    let start = bank.world.days_ago(88);
    let listed = provider_account("acct-2", "USD", start, vec![txn("q-1", day, "-42.10")]);
    bank.world.fake.push(Ok(fetched(vec![listed])));
    assert_eq!(bank.world.sync().await.status, SyncRunStatus::Succeeded);
    assert_eq!(bank.counts().await, (2, 1), "it joins one of the two");
}

/// A provider that sends changes says itself what is gone: what it leaves out is still there.
#[tokio::test]
async fn a_provider_that_sends_changes_is_never_asked_about() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    for id in ["p-1", "p-2"] {
        bank.world
            .server
            .clock
            .advance(SignedDuration::from_hours(24));
        let mut listed = provider_account("acct-1", "USD", day, vec![txn(id, day, "-42.10")]);
        listed.coverage = Coverage::Delta;
        bank.world.fake.push(Ok(fetched(vec![listed])));
        bank.world.sync().await;
    }
    assert_eq!(bank.counts().await, (2, 0));
}
