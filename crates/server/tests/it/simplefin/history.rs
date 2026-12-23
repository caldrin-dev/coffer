//! What a household ends up with over weeks of daily syncs, against a bridge that answers
//! only from the day it is asked for, as the real one does.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use super::{Script, World, world};
use axum::extract::{Query, State};
use axum::http::Method;
use axum::routing::get;
use axum::{Json, Router};
use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{AccountId, ConnectionId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::sync::SyncRunStatus;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{CategoryKind, ReviewStatus, SplitInput};
use coffer_server::ledger::accounts::NewAccountInput;
use coffer_server::ledger::categories::{CategoryGroupInput, CategoryInput};
use coffer_server::ledger::transactions::{NewManualTransactionInput, TransactionPatch};
use coffer_server::testkit::MockUpstream;
use coffer_store::{MissingDays, ProviderAccountUpsert, SyncRunRecord, TransactionRecord};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const CHECKING: &str = "ACT-CHECKING";
const CARD: &str = "ACT-CARD";
const EXAMPLE_BANK: &str = "Example Bank";
const OAK_BANK: &str = "Oak Bank";
const EXAMPLE_BANK_DOWN: &str = "Connection to Example Bank may need attention";

#[derive(Clone)]
struct Purchase {
    shop: &'static str,
    /// Unix seconds.
    at: i64,
    amount: &'static str,
    pending: bool,
}

struct BankAccount {
    id: &'static str,
    bank: &'static str,
    currency: &'static str,
    balance_at: i64,
    purchases: Vec<Purchase>,
}

/// What the bridge knows now.
#[derive(Default)]
struct Bank {
    errors: Vec<&'static str>,
    accounts: Vec<BankAccount>,
    /// The first moment each request asked for, in unix seconds.
    asked_from: Vec<i64>,
}

type SharedBank = Arc<Mutex<Bank>>;

async fn answer(
    State(bank): State<SharedBank>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let start: i64 = query["start-date"].parse().unwrap();
    let mut bank = bank.lock().unwrap();
    bank.asked_from.push(start);
    let accounts: Vec<Value> = bank
        .accounts
        .iter()
        .map(|account| {
            let transactions: Vec<Value> = account
                .purchases
                .iter()
                .filter(|purchase| purchase.at >= start)
                .map(|purchase| {
                    json!({
                        "id": format!("{}-{}", purchase.shop, purchase.pending),
                        "posted": if purchase.pending { 0 } else { purchase.at },
                        "transacted_at": purchase.at,
                        "amount": purchase.amount,
                        "description": purchase.shop,
                        "pending": purchase.pending,
                    })
                })
                .collect();
            json!({
                "org": { "domain": "example.com", "name": account.bank,
                         "sfin-url": "https://bridge.example/simplefin" },
                "id": account.id,
                "name": account.id,
                "currency": account.currency,
                "balance": "100.00",
                "balance-date": account.balance_at,
                "transactions": transactions,
            })
        })
        .collect();
    Json(json!({ "errors": bank.errors, "accounts": accounts }))
}

struct Household {
    world: World,
    bank: SharedBank,
    connection: ConnectionId,
}

impl Household {
    /// A connection to a bridge that knows no account yet.
    async fn new() -> Self {
        let bank = SharedBank::default();
        let mock = MockUpstream::start(
            Router::new()
                .route("/simplefin/accounts", get(answer))
                .with_state(Arc::clone(&bank)),
        )
        .await;
        let World {
            server,
            alice,
            writer,
            ..
        } = world().await;
        let world = World {
            server: server.with_simplefin(&mock),
            mock,
            script: Arc::new(Script::default()),
            alice,
            writer,
        };
        let connection = world.seeded().await;
        Self {
            world,
            bank,
            connection,
        }
    }

    fn days_ago(&self, days: i64) -> i64 {
        (self.world.server.clock.now() - SignedDuration::from_hours(24 * days)).as_second()
    }

    fn opens(&self, id: &'static str) {
        self.opens_at(EXAMPLE_BANK, id);
    }

    fn opens_at(&self, bank: &'static str, id: &'static str) {
        self.bank.lock().unwrap().accounts.push(BankAccount {
            id,
            bank,
            currency: "USD",
            balance_at: self.days_ago(0),
            purchases: Vec::new(),
        });
    }

    fn purchase(&self, days_ago: i64, shop: &'static str, amount: &'static str) -> Purchase {
        Purchase {
            shop,
            at: self.days_ago(days_ago),
            amount,
            pending: false,
        }
    }

    fn hold(&self, shop: &'static str) -> Purchase {
        Purchase {
            pending: true,
            ..self.purchase(0, shop, "-500.00")
        }
    }

    /// Changes what the bridge knows of the account `id`.
    fn change(&self, id: &str, change: impl FnOnce(&mut BankAccount)) {
        let mut bank = self.bank.lock().unwrap();
        let account = bank.accounts.iter_mut().find(|account| account.id == id);
        change(account.unwrap());
    }

    /// The bridge learns of `purchases` of the account `id`, and of its balance now.
    fn learns(&self, id: &str, purchases: Vec<Purchase>) {
        let balance_at = self.days_ago(0);
        self.change(id, |account| {
            account.balance_at = balance_at;
            account.purchases.extend(purchases);
        });
    }

    fn errors(&self, errors: Vec<&'static str>) {
        self.bank.lock().unwrap().errors = errors;
    }

    async fn sync(&self) -> SyncRunStatus {
        self.run().await.status
    }

    async fn run(&self) -> SyncRunRecord {
        self.world.sync(self.connection).await
    }

    fn day_passes(&self) {
        self.world
            .server
            .clock
            .advance(SignedDuration::from_hours(24));
    }

    /// `days` days pass, with a sync on each.
    async fn live(&self, days: u32) {
        for _ in 0..days {
            self.day_passes();
            self.sync().await;
        }
    }

    /// `days` days pass, with a sync on each and a new balance of the account `active`.
    async fn live_with(&self, active: &str, days: u32) {
        for _ in 0..days {
            self.day_passes();
            self.learns(active, Vec::new());
            self.sync().await;
        }
    }

    /// How many days back the last request went, and how many requests there were.
    fn asked(&self) -> (i64, usize) {
        let bank = self.bank.lock().unwrap();
        let from = *bank.asked_from.last().unwrap();
        (
            (self.days_ago(0) - from) / (24 * 60 * 60),
            bank.asked_from.len(),
        )
    }

    async fn missing(&self, id: &str) -> Option<MissingDays> {
        self.world.provider_account(id).await.missing
    }

    /// The shops of the account's transactions, a hold marked as one, sorted.
    async fn shops(&self, account: AccountId) -> Vec<String> {
        let mut shops: Vec<String> = self
            .world
            .transactions(account)
            .await
            .iter()
            .map(|txn| {
                let form = if txn.pending { " (hold)" } else { "" };
                format!("{}{form}", txn.raw_description.as_str())
            })
            .collect();
        shops.sort();
        shops
    }

    async fn bought_at(&self, account: AccountId, shop: &str) -> TransactionRecord {
        let all = self.world.transactions(account).await;
        all.into_iter()
            .find(|txn| txn.raw_description.as_str() == shop)
            .unwrap()
    }

    /// Files the transaction under a new category and marks it reviewed.
    async fn files(&self, txn: &TransactionRecord) {
        let ledger = self.world.server.app_state().ledger;
        let alice = &self.world.alice;
        let group = CategoryGroupInput {
            name: "Food group".into(),
            position: None,
        };
        let group = ledger
            .create_category_group(alice, group, None)
            .await
            .unwrap();
        let food = CategoryInput {
            group: group.id,
            name: "Food".into(),
            kind: CategoryKind::Expense,
            position: None,
        };
        let food = ledger.create_category(alice, food, None).await.unwrap();
        let patch = TransactionPatch {
            splits: Some(vec![SplitInput {
                category: food.id,
                minor_units: txn.amount_minor,
                goal: None,
            }]),
            review: Some(ReviewStatus::Reviewed),
            ..TransactionPatch::default()
        };
        ledger
            .update_transaction(alice, txn.id, patch)
            .await
            .unwrap();
    }

    /// Merges the hold at `hold` into the charge at `charge`.
    async fn merges(&self, account: AccountId, charge: &str, hold: &str) {
        let charge = self.bought_at(account, charge).await.id;
        let hold = self.bought_at(account, hold).await.id;
        let ledger = self.world.server.app_state().ledger;
        ledger
            .merge(&self.world.alice, charge, hold, true)
            .await
            .unwrap();
    }

    /// An account kept by hand, with one purchase entered in it. Only one no provider feeds
    /// takes an entry.
    async fn kept_by_hand(&self, days_ago: i64, minor_units: i64) -> (AccountId, TransactionId) {
        let ledger = self.world.server.app_state().ledger;
        let alice = &self.world.alice;
        let account = NewAccountInput {
            name: "Kept by hand".into(),
            kind: AccountKind::Checking,
            currency: Currency::parse("USD").unwrap(),
            liquidity: None,
            include_in_net_worth: None,
            include_in_forecast: None,
            belongs_to: None,
            beneficiary: None,
            opening_balance: None,
        };
        let account = ledger.create_account(alice, account, None).await.unwrap();
        let day = self.world.server.clock.now() - SignedDuration::from_hours(24 * days_ago);
        let entry = NewManualTransactionInput {
            account: account.id,
            posted_on: day.to_zoned_datetime(jiff::tz::TimeZone::UTC).date(),
            minor_units,
            description: "Entered by hand".into(),
            payee: None,
            memo: None,
            notes: None,
        };
        let entry = ledger
            .create_manual_transaction(alice, entry, None)
            .await
            .unwrap();
        (account.id, entry.id)
    }

    /// The account's transactions, without when each record was last seen: a sync that brings
    /// a record again changes that, and nothing else.
    async fn kept(&self, account: AccountId) -> Vec<TransactionRecord> {
        let mut all = self.world.transactions(account).await;
        for source in all.iter_mut().flat_map(|txn| &mut txn.sources) {
            source.last_seen_at = Timestamp::UNIX_EPOCH;
        }
        all
    }

    /// A second connection to the bridge replaces the first, its `CHECKING` bound to `account`.
    async fn reconnects_as_new(&mut self, account: AccountId) {
        let old = self.connection;
        self.connection = self.world.seeded().await;
        let mut tx = self.world.server.store.begin().await.unwrap();
        let again = tx
            .upsert_provider_account(ProviderAccountUpsert {
                connection: self.connection,
                provider_account_id: CHECKING.into(),
                name: CHECKING.into(),
                institution: None,
                currency_raw: "USD".into(),
                kind_hint: None,
                balance: None,
                seen_at: self.world.server.clock.now(),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.world
            .server
            .sync
            .remove_connection(&self.world.alice, old)
            .await
            .unwrap();
        let mut tx = self.world.server.store.begin().await.unwrap();
        tx.bind_provider_account(again.id, account).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// As the upgrade leaves every account: nothing is known to be covered.
    async fn upgrades(&self) {
        self.world
            .server
            .store
            .execute_unchecked_for_tests(
                "UPDATE provider_accounts SET covered_to = NULL, reached_to = NULL, \
                 last_answered_at = last_seen_at WHERE connection_id = ?",
                &self.connection.to_string(),
            )
            .await
            .unwrap();
    }
}

/// The bridge keeps listing an account whose bank link needs a new login, with an error beside
/// it and nothing new in it. Once the member logs in again, the purchases made meanwhile are
/// all within what the bridge offers, and must all arrive.
#[tokio::test]
async fn purchases_made_while_a_bank_link_was_broken_arrive_once_it_works() {
    let home = Household::new().await;
    home.opens(CHECKING);
    home.learns(CHECKING, vec![home.purchase(2, "BEFORE", "-10.00")]);
    assert_eq!(home.sync().await, SyncRunStatus::Succeeded);
    let checking = home.world.bind(CHECKING, AccountKind::Checking).await;

    home.errors(vec![EXAMPLE_BANK_DOWN]);
    home.live(30).await;

    home.errors(Vec::new());
    home.learns(
        CHECKING,
        vec![
            home.purchase(27, "EARLY OUTAGE", "-20.00"),
            home.purchase(5, "LATE OUTAGE", "-30.00"),
        ],
    );
    assert_eq!(home.sync().await, SyncRunStatus::Succeeded);
    home.live(2).await;

    assert_eq!(
        home.shops(checking).await,
        ["BEFORE", "EARLY OUTAGE", "LATE OUTAGE"]
    );
}

/// A bank added at the bridge to a connection that has synced for weeks gets the history a
/// first sync gets.
#[tokio::test]
async fn an_account_added_to_a_syncing_connection_gets_its_whole_history() {
    let home = Household::new().await;
    home.opens(CHECKING);
    home.live(20).await;

    home.opens(CARD);
    home.learns(
        CARD,
        vec![
            home.purchase(80, "OLDEST", "-10.00"),
            home.purchase(40, "OLDER", "-20.00"),
            home.purchase(5, "RECENT", "-30.00"),
        ],
    );
    home.live(3).await;
    let card = home.world.bind(CARD, AccountKind::CreditCard).await;

    assert_eq!(home.shops(card).await, ["OLDER", "OLDEST", "RECENT"]);
}

/// An account the bridge left out for longer than its maximum window, while another account of
/// the connection went on syncing, gets the whole window when it returns.
#[tokio::test]
async fn an_account_back_after_a_long_absence_gets_the_whole_window() {
    let home = Household::new().await;
    home.opens(CARD);
    home.opens(CHECKING);
    home.sync().await;
    let card = home.world.bind(CARD, AccountKind::CreditCard).await;
    let mut away = home.bank.lock().unwrap().accounts.remove(0);

    home.live(100).await;

    away.purchases = vec![
        home.purchase(60, "WHILE AWAY", "-20.00"),
        home.purchase(5, "RECENT", "-30.00"),
    ];
    home.bank.lock().unwrap().accounts.push(away);
    home.live(3).await;

    assert_eq!(home.shops(card).await, ["RECENT", "WHILE AWAY"]);
}

/// Days on which the bridge leaves the account out, or coffer refuses what it says of it, cover
/// nothing: what was bought then arrives afterwards.
#[tokio::test]
async fn days_without_a_usable_answer_are_asked_for_again() {
    for refused in [false, true] {
        let home = Household::new().await;
        home.opens(CARD);
        home.opens_at(OAK_BANK, CHECKING);
        home.sync().await;
        let card = home.world.bind(CARD, AccountKind::CreditCard).await;
        if refused {
            home.change(CARD, |account| account.currency = "EUR");
            home.live_with(CHECKING, 30).await;
            home.change(CARD, |account| account.currency = "USD");
        } else {
            let away = home.bank.lock().unwrap().accounts.remove(0);
            home.live_with(CHECKING, 30).await;
            home.bank.lock().unwrap().accounts.push(away);
        }
        home.learns(CARD, vec![home.purchase(27, "MEANWHILE", "-20.00")]);
        home.sync().await;

        assert_eq!(home.shops(card).await, ["MEANWHILE"], "refused: {refused}");
        assert_eq!(home.missing(CARD).await, None, "refused: {refused}");
    }
}

/// The first sync after the upgrade asks once for the whole window again. It brings back 88
/// days the household already has, some of them from a connection since removed, and changes
/// nothing of them.
#[tokio::test]
async fn the_upgrade_asks_once_for_everything_and_changes_nothing() {
    for replaced in [false, true] {
        let mut home = Household::new().await;
        home.opens(CHECKING);
        home.learns(
            CHECKING,
            vec![
                home.purchase(80, "GROCER", "-10.00"),
                home.purchase(60, "INN", "-20.00"),
                Purchase {
                    pending: true,
                    ..home.purchase(62, "INN DEPOSIT", "-35.00")
                },
                home.purchase(30, "BAKER", "-10.00"),
                home.purchase(30, "BUTCHER", "-10.00"),
            ],
        );
        home.sync().await;
        let checking = home.world.bind(CHECKING, AccountKind::Checking).await;
        home.files(&home.bought_at(checking, "GROCER").await).await;
        home.merges(checking, "INN", "INN DEPOSIT").await;
        if replaced {
            // By then the bank has dropped the settled hold, which a new connection would
            // otherwise import as its own.
            home.change(CHECKING, |account| {
                account.purchases.retain(|one| !one.pending)
            });
            home.reconnects_as_new(checking).await;
        }
        home.live_with(CHECKING, 3).await;
        home.learns(CHECKING, vec![home.purchase(0, "NEWER", "-5.00")]);
        home.sync().await;
        let before = home.kept(checking).await;
        assert_eq!(before.len(), 5, "replaced: {replaced}");
        assert!(home.asked().0 < 20, "replaced: {replaced}");

        home.upgrades().await;
        home.day_passes();
        home.learns(CHECKING, Vec::new());
        assert_eq!(home.sync().await, SyncRunStatus::Succeeded);

        assert!(home.asked().0 > 80, "replaced: {replaced}");
        let after = home.kept(checking).await;
        assert!(
            after == before,
            "a transaction changed, replaced: {replaced}"
        );
        assert_eq!(home.missing(CHECKING).await, None);
        home.live_with(CHECKING, 1).await;
        assert!(home.asked().0 < 20, "once, replaced: {replaced}");
    }
}

/// The whole window asked for after the upgrade brings back a purchase someone had entered by
/// hand, two days before the bank's date, in an account linked since. An entry is never merged
/// with an imported purchase (spec §8.4): the two of before stay the only ones, as they were.
#[tokio::test]
async fn the_upgrade_adds_nothing_beside_an_entry_and_its_imported_copy() {
    for replaced in [false, true] {
        let mut home = Household::new().await;
        home.opens(CHECKING);
        home.learns(CHECKING, vec![home.purchase(60, "INN", "-20.00")]);
        home.sync().await;
        let (checking, entry) = home.kept_by_hand(62, -2000).await;
        let held = home.world.provider_account(CHECKING).await.id;
        let sync = &home.world.server.sync;
        sync.bind(&home.world.alice, held, checking).await.unwrap();
        let copy = home.bought_at(checking, "INN").await.id;
        let ledger = home.world.server.app_state().ledger;
        let merge = ledger.merge(&home.world.alice, entry, copy, true).await;
        assert!(merge.is_err(), "replaced: {replaced}");
        if replaced {
            home.reconnects_as_new(checking).await;
        }
        home.live_with(CHECKING, 3).await;
        let before = home.kept(checking).await;
        assert_eq!(before.len(), 2, "before, replaced: {replaced}");

        home.upgrades().await;
        home.day_passes();
        home.learns(CHECKING, Vec::new());
        assert_eq!(home.sync().await, SyncRunStatus::Succeeded);

        assert!(home.asked().0 > 80, "replaced: {replaced}");
        let after = home.kept(checking).await;
        assert!(after == before, "one changed, replaced: {replaced}");
    }
}

/// The whole window can drop the record of a hold a person merged into its charge, once the
/// bank no longer lists it: the charge stays as it was, and stays one.
#[tokio::test]
async fn the_upgrade_keeps_a_merge_whose_hold_is_no_longer_listed() {
    let home = Household::new().await;
    home.opens(CHECKING);
    let deposit = Purchase {
        pending: true,
        ..home.purchase(62, "INN DEPOSIT", "-35.00")
    };
    home.learns(CHECKING, vec![home.purchase(60, "INN", "-20.00"), deposit]);
    home.sync().await;
    let checking = home.world.bind(CHECKING, AccountKind::Checking).await;
    home.merges(checking, "INN", "INN DEPOSIT").await;
    let merged = home.bought_at(checking, "INN").await;
    home.change(CHECKING, |account| {
        account.purchases.retain(|one| !one.pending)
    });
    home.live_with(CHECKING, 3).await;

    home.upgrades().await;
    assert_eq!(home.sync().await, SyncRunStatus::Succeeded);

    assert!(home.asked().0 > 80);
    assert_eq!(home.shops(checking).await, ["INN"]);
    let after = home.bought_at(checking, "INN").await;
    let shown = |txn: &TransactionRecord| (txn.id, txn.posted_on, txn.amount_minor, txn.pending);
    assert!(shown(&after) == shown(&merged), "the charge changed");
}

/// An error says nothing about a hold at the bank it names, and nothing against what another
/// bank answers.
#[tokio::test]
async fn a_hold_stays_while_its_own_bank_is_in_doubt() {
    let home = Household::new().await;
    home.opens(CHECKING);
    home.opens_at(OAK_BANK, CARD);
    home.learns(CHECKING, vec![home.hold("HOTEL")]);
    home.learns(CARD, vec![home.hold("RENTAL")]);
    home.sync().await;
    let checking = home.world.bind(CHECKING, AccountKind::Checking).await;
    let card = home.world.bind(CARD, AccountKind::CreditCard).await;

    home.change(CHECKING, |account| account.purchases.clear());
    home.change(CARD, |account| account.purchases.clear());
    home.errors(vec![EXAMPLE_BANK_DOWN]);
    home.sync().await;
    assert_eq!(home.shops(checking).await, ["HOTEL (hold)"]);
    assert_eq!(home.shops(card).await, Vec::<String>::new());

    home.errors(Vec::new());
    home.sync().await;
    assert_eq!(home.shops(checking).await, Vec::<String>::new());
}

/// An answer in doubt that brings a hold's charge posts the hold, as any answer does: what a
/// person did to it is kept, and nothing is there twice. A hold it says nothing of stays, and
/// is named as what a charge in other words may be.
#[tokio::test]
async fn a_charge_in_an_answer_in_doubt_posts_its_hold() {
    for charged in ["-500.00", "-510.00"] {
        let home = Household::new().await;
        home.opens(CHECKING);
        let rental = home.purchase(0, "RENTAL", "-90.00");
        let rental = Purchase {
            pending: true,
            ..rental
        };
        home.learns(CHECKING, vec![home.hold("HOTEL"), rental]);
        home.sync().await;
        let checking = home.world.bind(CHECKING, AccountKind::Checking).await;
        home.files(&home.bought_at(checking, "HOTEL").await).await;
        let hold = home.bought_at(checking, "HOTEL").await;

        home.day_passes();
        home.change(CHECKING, |account| account.purchases.clear());
        let hotel = home.purchase(0, "HOTEL", charged);
        home.learns(CHECKING, vec![hotel, home.purchase(0, "GARAGE", "-90.00")]);
        home.errors(vec![EXAMPLE_BANK_DOWN]);
        home.sync().await;

        let shops = home.shops(checking).await;
        assert_eq!(shops, ["GARAGE", "HOTEL", "RENTAL (hold)"], "{charged}");
        let charge = home.bought_at(checking, "HOTEL").await;
        assert!(charge.id == hold.id, "it is another one, {charged}");
        assert!(charge.review == hold.review, "the review went, {charged}");
        assert_eq!(charge.splits.len(), 1, "{charged}");
        let garage = home.bought_at(checking, "GARAGE").await;
        let rental = home.bought_at(checking, "RENTAL").await;
        assert!(
            garage.duplicate_candidates == [rental.id],
            "nobody is asked whether they are one, {charged}"
        );

        home.errors(Vec::new());
        home.sync().await;
        let shops = home.shops(checking).await;
        assert_eq!(shops, ["GARAGE", "HOTEL"], "once trusted, {charged}");
    }
}

/// An old balance alone is a doubt, not a fault: an idle account has one too. Its holds stay,
/// and however long it was idle, no transaction is said to be missing when it is used again.
/// The syncs then go back as far as the bridge does.
#[tokio::test]
async fn an_idle_account_keeps_its_holds_and_is_never_said_to_miss_anything() {
    let home = Household::new().await;
    home.opens(CARD);
    home.opens_at(OAK_BANK, CHECKING);
    home.learns(CARD, vec![home.hold("HOTEL")]);
    home.sync().await;
    let card = home.world.bind(CARD, AccountKind::CreditCard).await;
    home.live_with(CHECKING, 6).await;
    home.change(CARD, |account| account.purchases.clear());
    home.live_with(CHECKING, 100).await;
    assert_eq!(home.shops(card).await, ["HOTEL (hold)"]);
    assert!(home.asked().0 < 20, "an idle account asks for no more");

    home.learns(CARD, vec![home.purchase(60, "LATE NEWS", "-20.00")]);
    let first = home.run().await;
    let second = home.run().await;

    assert!(home.asked().0 > 80);
    for run in [first, second] {
        assert!(!run.detail.unwrap().contains("missing"));
    }
    assert_eq!(home.missing(CARD).await, None);
    let shops = home.shops(card).await;
    assert!(shops.contains(&"LATE NEWS".to_owned()));
}

/// A link nobody repairs makes the syncs ask for more days only until the bridge would have
/// none of its missing ones left, and never makes them ask twice.
#[tokio::test]
async fn a_link_broken_for_good_does_not_widen_every_sync_for_ever() {
    let home = Household::new().await;
    home.opens(CARD);
    home.opens_at(OAK_BANK, CHECKING);
    home.sync().await;
    home.errors(vec![EXAMPLE_BANK_DOWN]);

    home.live_with(CHECKING, 50).await;
    assert!(home.asked().0 > 50);
    home.live_with(CHECKING, 45).await;
    let (days, requests) = home.asked();
    assert!(days < 20);
    assert_eq!(requests, 96, "one for each sync");
}

/// After an outage longer than the bridge goes back, the days nobody can give any more are
/// named, and a second such outage adds its own.
#[tokio::test]
async fn days_lost_to_a_long_outage_are_named() {
    let home = Household::new().await;
    home.opens(CARD);
    home.opens_at(OAK_BANK, CHECKING);
    let mut lost: Option<MissingDays> = None;
    for outage in ["first", "second"] {
        home.learns(CARD, Vec::new());
        home.sync().await;
        home.sync().await;
        let last_good = home.world.server.clock.now();
        home.errors(vec![EXAMPLE_BANK_DOWN]);
        home.live_with(CHECKING, 100).await;
        home.errors(Vec::new());
        home.learns(CARD, Vec::new());

        home.sync().await;
        assert_eq!(home.missing(CARD).await, lost, "not asked for all yet");
        let run = home.run().await;

        let missing = home.missing(CARD).await.unwrap();
        let last_good = last_good.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        assert_eq!(missing.until, last_good + jiff::Span::new().days(11));
        assert_eq!(missing.from, lost.map_or(last_good, |days| days.from));
        lost = Some(missing);
        assert_eq!(run.status, SyncRunStatus::Partial, "{outage}");
        assert!(run.detail.unwrap().contains("may be missing"), "{outage}");
        home.day_passes();
        home.learns(CARD, Vec::new());
        home.learns(CHECKING, Vec::new());
        assert_eq!(home.sync().await, SyncRunStatus::Succeeded, "said once");
    }
    assert_eq!(home.missing(CHECKING).await, None);

    let (_, _, listed) = home
        .world
        .call(Method::GET, "/api/v1/provider-accounts", &Value::Null)
        .await;
    let items = listed["items"].as_array().unwrap();
    let card = items.iter().find(|item| item["name"] == CARD).unwrap();
    let days = lost.unwrap();
    assert_eq!(
        card["missing_transactions"],
        json!({ "from": days.from, "until": days.until })
    );
}
