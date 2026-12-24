//! Unbinding a provider account through the service: its balances, who may, what is refused,
//! a sync under way, and a failure. What becomes of its transactions is in
//! `matching/unbinding.rs`.

use std::sync::Arc;

use coffer_domain::accounts::AccountKind;
use coffer_domain::audit::AuditActor;
use coffer_domain::identity::{Actor, Role, Scope, Via};
use coffer_domain::ids::{AgentTokenId, ProviderAccountId};
use coffer_domain::money::Currency;
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_domain::sync::SyncTrigger;
use coffer_server::ledger::transactions::{NewManualTransactionInput, Patch, TransactionPatch};
use coffer_server::sync::SyncError;
use coffer_server::sync::connections::{NewLinkedAccountInput, UnbindView};
use coffer_server::sync::provider::FetchResult;
use jiff::SignedDuration;

use super::kept_balances::{FEED, balance_of};
use super::{World, reported, txn, world};

impl World {
    pub(super) async fn unbind_feed(&self) -> Result<UnbindView, SyncError> {
        let feed = self.provider_account(FEED).await;
        let sync = &self.server.sync;
        let preview = sync.unbind_preview(&self.alice, feed.id).await?;
        let done = sync
            .unbind(&self.alice, feed.id, feed.account.unwrap())
            .await?;
        assert_eq!(preview, done, "the preview said something else");
        Ok(done)
    }
}

#[tokio::test]
async fn balances_go_back_and_come_again() {
    let world = world().await;
    world.report(3, "10.00", "USD").await;
    world.report(2, "11.00", "USD").await;
    let target = world.account("Checking", "USD").await;
    world.manual(target, world.day(9), 700).await;
    world.bind_feed(target).await;
    world.report(1, "12.00", "USD").await;
    world.manual(target, world.day(1), 1250).await;
    world.report(0, "13.00", "USD").await;
    let bound = world.history(target).await;

    let done = world.unbind_feed().await.unwrap();

    let manual = |ago, minor| (world.day(ago).to_string(), minor, "manual".to_owned());
    assert_eq!(
        world.history(target).await,
        [manual(1, 1250), manual(9, 700)]
    );
    let kept = |ago, minor| (world.day(ago).to_string(), minor);
    assert_eq!(
        world.kept(world.connection).await,
        [kept(3, 1000), kept(2, 1100), kept(0, 1300)]
    );
    assert_eq!(done.balance_days_taken_back, 3);
    assert_eq!(done.balance_days_unattributed, 0);
    let entry = world.audit_actions("provider_account.unbind").await;
    assert_eq!(entry.len(), 1);
    let alice = AuditActor::Member {
        member: world.alice.member,
        agent: None,
    };
    assert_eq!(entry[0].actor, alice);

    world.bind_feed(target).await;
    assert!(world.history(target).await == bound, "not as it was");
    assert_eq!(world.kept(world.connection).await, []);
}

#[tokio::test]
async fn unbinding_forgets_a_refused_balance() {
    let world = world().await;
    world.report(1, "10.00", "USD").await;
    let target = world.account("Checking", "USD").await;
    world.bind_feed(target).await;
    world.report(60, "99.00", "USD").await;
    assert!(world.provider_account(FEED).await.old_balance_refused);

    world.unbind_feed().await.unwrap();

    assert!(!world.provider_account(FEED).await.old_balance_refused);
}

#[tokio::test]
async fn what_can_not_be_unbound_is_refused() {
    let world = world().await;
    let sync = &world.server.sync;
    let alice = &world.alice;
    world.report(1, "10.00", "USD").await;
    let feed = world.provider_account(FEED).await.id;
    let target = world.account("Checking", "USD").await;
    let elsewhere = world.account("Savings", "USD").await;

    let unknown = ProviderAccountId::new();
    let preview = sync.unbind_preview(alice, unknown).await;
    assert!(matches!(preview, Err(SyncError::NotFound)), "unknown");
    let done = sync.unbind(alice, unknown, target).await;
    assert!(matches!(done, Err(SyncError::NotFound)), "unknown");
    let preview = sync.unbind_preview(alice, feed).await;
    assert!(matches!(preview, Err(SyncError::Conflict(_))), "not bound");
    let done = sync.unbind(alice, feed, target).await;
    assert!(matches!(done, Err(SyncError::Conflict(_))), "not bound");

    world.bind_feed(target).await;
    let done = sync.unbind(alice, feed, elsewhere).await;
    assert!(matches!(done, Err(SyncError::Conflict(_))), "elsewhere");

    assert_eq!(world.provider_account(FEED).await.account, Some(target));
}

/// A household that goes on by hand once its provider is gone: everything it reported stays,
/// since nothing could bring it back, and the account takes hand-entered transactions.
#[tokio::test]
async fn a_removed_connections_account_goes_on_by_hand() {
    let world = world().await;
    let mut data = balance_of(FEED, "USD", world.day(1), "10.00");
    data.transactions = vec![txn("t-1", "-4.50"), txn("t-2", "-7.25")];
    world.sync_once(vec![data]).await;
    let target = world.account("Checking", "USD").await;
    world.bind_feed(target).await;
    let sync = &world.server.sync;
    let removed = sync.remove_connection(&world.alice, world.connection);
    removed.await.unwrap();
    let (before, history) = (
        world.transactions(target).await,
        world.history(target).await,
    );
    let store = &world.server.store;
    let linked = store.account_is_linked(target).await.unwrap();
    assert!(!linked, "a removed connection feeds nothing");

    let done = world.unbind_feed().await.unwrap();

    assert!(done.history_stays, "not said");
    let counts = [done.records_held, done.transactions_deleted];
    assert_eq!(counts, [0, 0], "taken away");
    let after = world.transactions(target).await;
    assert!(after == before, "the history changed");
    assert_eq!(world.history(target).await, history);
    let linked = store.account_is_linked(target).await.unwrap();
    assert!(!linked, "still refuses what is entered by hand");
    let bound_to = world.provider_account(FEED).await.account;
    assert_eq!(bound_to, None, "still bound");
    let entries = world.audit_actions("provider_account.unbind").await;
    assert_eq!(entries.len(), 1);
    let coffee = NewManualTransactionInput {
        account: target,
        posted_on: world.day(0),
        minor_units: -350,
        description: "COFFEE".into(),
        payee: None,
        memo: None,
        notes: None,
    };
    let ledger = world.server.app_state().ledger;
    let entered = ledger.create_manual_transaction(&world.alice, coffee, None);
    entered.await.unwrap();
    assert_eq!(world.transactions(target).await.len(), before.len() + 1);

    let feed = world.provider_account(FEED).await.id;
    let again = sync.bind(&world.alice, feed, target).await;
    assert!(matches!(again, Err(SyncError::Conflict(_))), "bound again");
}

/// Refused before any lookup, so an unknown provider account answers the same.
#[tokio::test]
async fn only_who_may_bind_may_unbind() {
    let world = world().await;
    world.report(1, "10.00", "USD").await;
    let target = world.account("Checking", "USD").await;
    world.bind_feed(target).await;
    let feed = world.provider_account(FEED).await.id;
    let agent = |scope, areas| Actor {
        member: world.alice.member,
        role: Role::Admin,
        via: Via::Agent {
            token: AgentTokenId::new(),
            scope,
            areas,
        },
    };
    let plan = TokenAreas::only([WriteArea::Plan]);
    let refused = [
        ("a reader", agent(Scope::Read, TokenAreas::Everything)),
        ("a token of one area", agent(Scope::Write, plan)),
    ];
    let sync = &world.server.sync;
    for (case, actor) in refused {
        for of in [feed, ProviderAccountId::new()] {
            let preview = sync.unbind_preview(&actor, of).await;
            assert!(matches!(preview, Err(SyncError::Denied(_))), "{case}");
            let done = sync.unbind(&actor, of, target).await;
            assert!(matches!(done, Err(SyncError::Denied(_))), "{case}");
        }
    }
    assert_eq!(world.provider_account(FEED).await.account, Some(target));
}

/// What a sync fetched before the unbind and applies after it is held.
#[tokio::test]
async fn an_unbind_during_a_sync_holds_what_it_brings() {
    let world = world().await;
    let mut first = balance_of(FEED, "USD", world.day(1), "10.00");
    first.transactions = vec![txn("t-1", "-4.50")];
    world.sync_once(vec![first]).await;
    let target = world.account("Checking", "USD").await;
    world.bind_feed(target).await;
    assert_eq!(world.transactions(target).await.len(), 1);
    world.server.clock.advance(SignedDuration::from_hours(25));
    let gate = world.fake.hold_next_fetch();
    let mut next = balance_of(FEED, "USD", world.day(0), "8.00");
    next.transactions = vec![txn("t-1", "-4.50"), txn("t-2", "-2.00")];
    world.fake.push(Ok(FetchResult {
        accounts: vec![next],
        connection_errors: Vec::new(),
        skipped: 0,
        cursor: None,
    }));
    let run = world
        .server
        .sync
        .request_sync(Some(&world.alice), world.connection, SyncTrigger::Manual)
        .await
        .unwrap();
    let sync = Arc::clone(&world.server.sync);
    let running = tokio::spawn(async move { sync.run(run.id).await });

    gate.entered().await;
    let done = world.unbind_feed().await.unwrap();
    gate.release();
    running.await.unwrap().unwrap();

    assert_eq!(done.transactions_deleted, 1);
    assert!(world.transactions(target).await.is_empty(), "written to it");
    assert_eq!(world.history(target).await, []);
    assert_eq!(world.kept(world.connection).await.len(), 2);
    let feed = world.provider_account(FEED).await;
    let mut tx = world.server.store.begin_read().await.unwrap();
    assert_eq!(tx.held_sources(feed.id).await.unwrap().len(), 2);
}

/// Bound to the wrong account, then to the right one, with a balance entered by hand in each.
#[tokio::test]
async fn the_daily_values_of_both_accounts_are_a_rebuilds_after_a_move() {
    let world = world().await;
    let store = &world.server.store;
    world.report(5, "10.00", "USD").await;
    let wrong = world.account("Checking", "USD").await;
    let right = world.account("Savings", "USD").await;
    world.manual(wrong, world.day(6), 700).await;
    world.manual(right, world.day(4), 900).await;
    store.rebuild_net_worth(world.today()).await.unwrap();
    world.bind_feed(wrong).await;
    world.report(3, "12.00", "USD").await;

    world.unbind_feed().await.unwrap();
    world.report(2, "13.00", "USD").await;
    world.bind_feed(right).await;

    let moved = store.daily_values_for_tests().await.unwrap();
    store.rebuild_net_worth(world.today()).await.unwrap();
    let rebuilt = store.daily_values_for_tests().await.unwrap();
    assert!(!moved.is_empty(), "no values");
    assert!(moved == rebuilt, "not what a rebuild writes");
    let minor = |on, minor, source: &str| (world.day(on).to_string(), minor, source.to_owned());
    assert_eq!(world.history(wrong).await, [minor(6, 700, "manual")]);
    let there = [
        minor(2, 1300, "sync"),
        minor(3, 1200, "sync"),
        minor(4, 900, "manual"),
        minor(5, 1000, "sync"),
    ];
    assert_eq!(world.history(right).await, there);
}

/// The provider changes its account's currency while its records are held: none of an amount
/// is brought into an account of the new one, whether it was ever bound or not.
#[tokio::test]
async fn a_held_amount_never_becomes_another_currencys() {
    for bound_before in [false, true] {
        let case = format!("bound before: {bound_before}");
        let world = world().await;
        let old = vec![txn("t-1", "-4.50"), txn("t-2", "-7.25")];
        world
            .sync_once(vec![reported(FEED, "USD", None, old)])
            .await;
        let dollars = world.account("Checking", "USD").await;
        let euros = world.account("Euro account", "EUR").await;
        if bound_before {
            world.bind_feed(dollars).await;
            world.unbind_feed().await.unwrap();
        }
        let new = vec![txn("t-2", "-7.25"), txn("t-3", "-1.00")];
        world
            .sync_once(vec![reported(FEED, "EUR", None, new.clone())])
            .await;
        let feed = world.provider_account(FEED).await;

        let sync = &world.server.sync;
        let bound = sync.bind(&world.alice, feed.id, euros).await.unwrap();

        assert_eq!(bound.records_other_currency, 1, "{case}: not counted");
        let there = world.transactions(euros).await;
        let mut ids: Vec<&str> = there
            .iter()
            .map(|one| one.sources[0].provider_txn_id.as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, ["t-2", "t-3"], "{case}: not those in euros");
        let held = async || {
            let mut tx = world.server.store.begin_read().await.unwrap();
            tx.held_sources(feed.id).await.unwrap()
        };
        let left = held().await;
        assert_eq!(left.len(), 1, "{case}: lost, or brought in");
        assert!(
            left[0].currency == Some(Currency::parse("USD").unwrap()),
            "{case}: relabelled"
        );

        // Later syncs leave it held, and so does unbinding.
        world
            .sync_once(vec![reported(FEED, "EUR", None, new)])
            .await;
        assert_eq!(world.transactions(euros).await.len(), 2, "{case}: later");
        world.unbind_feed().await.unwrap();
        world
            .sync_once(vec![reported(FEED, "USD", None, Vec::new())])
            .await;
        world.bind_feed(dollars).await;
        let there = world.transactions(dollars).await;
        assert_eq!(there.len(), 1, "{case}: not back in its currency");
        assert_eq!(there[0].amount_minor, -450, "{case}: another amount");
        assert_eq!(held().await.len(), 2, "{case}: euros in dollars");
    }
}

/// The provider changes its account's currency after someone wrote on a transaction of it:
/// no account of the new currency takes that transaction, which stays and is counted, while
/// the rest binds.
#[tokio::test]
async fn a_transaction_never_moves_to_an_account_of_another_currency() {
    let world = world().await;
    let spent = |currency| reported(FEED, currency, None, vec![txn("t-1", "-4.50")]);
    world.sync_once(vec![spent("USD")]).await;
    let dollars = world.account("Checking", "USD").await;
    world.bind_feed(dollars).await;
    let written_on = world.transactions(dollars).await.remove(0).id;
    let patch = TransactionPatch {
        notes: Patch::Set("mine".into()),
        ..TransactionPatch::default()
    };
    let ledger = world.server.app_state().ledger;
    let noted = ledger.update_transaction(&world.alice, written_on, patch);
    noted.await.unwrap();
    world.unbind_feed().await.unwrap();
    world.sync_once(vec![spent("EUR")]).await;
    let feed = world.provider_account(FEED).await;
    assert_eq!(feed.currency_raw, "EUR");
    let before = world.transactions(dollars).await;

    let sync = &world.server.sync;
    let refused = sync.bind(&world.alice, feed.id, dollars).await;
    assert!(matches!(refused, Err(SyncError::CurrencyMismatch)));
    let input = NewLinkedAccountInput {
        name: None,
        kind: Some(AccountKind::Checking),
        liquidity: None,
        include_in_net_worth: None,
        include_in_forecast: None,
        belongs_to: None,
        beneficiary: None,
    };
    let created = sync.create_account_and_bind(&world.alice, feed.id, input);
    let euros = created.await.unwrap().account.id;

    let after = world.transactions(dollars).await;
    assert!(after == before, "the transaction changed");
    let there = world.transactions(euros).await;
    assert_eq!(there.len(), 1, "what came again in euros");
    assert!(there[0].id != written_on, "moved");
    let bound = world.audit_actions("provider_account.bind").await;
    let bound = &bound.last().unwrap().changes;
    let bound = serde_json::to_value(bound).unwrap().to_string();
    assert!(bound.contains("left_behind"), "not in the audit entry");

    world.unbind_feed().await.unwrap();
    let again = sync.bind(&world.alice, feed.id, euros).await.unwrap();
    assert_eq!(again.left_behind, 1, "not counted");
}

/// A failure at the unbind's last write undoes all of it.
#[tokio::test]
async fn an_unbind_that_fails_changes_nothing() {
    let world = world().await;
    let mut data = reported(FEED, "USD", None, vec![txn("t-1", "-4.50")]);
    data.balance = balance_of(FEED, "USD", world.day(1), "10.00").balance;
    world.sync_once(vec![data]).await;
    let target = world.account("Checking", "USD").await;
    world.bind_feed(target).await;
    let transactions = world.transactions(target).await;
    let history = world.history(target).await;
    let store = &world.server.store;
    store.inject_unbind_audit_failure_for_tests().await.unwrap();
    let audited = world.audit().await.len();

    let failed = world.unbind_feed().await;

    assert!(matches!(failed, Err(SyncError::Store(_))));
    assert_eq!(world.audit().await.len(), audited);
    let after = world.transactions(target).await;
    assert!(after == transactions, "a transaction changed");
    assert_eq!(world.history(target).await, history);
    assert_eq!(world.kept(world.connection).await, []);
    assert_eq!(world.provider_account(FEED).await.account, Some(target));
}
