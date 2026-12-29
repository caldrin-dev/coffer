//! What an import refuses (§7), what keeps statements and banks apart, and that a failure at any
//! write leaves nothing.

use std::time::Duration;

use coffer_domain::accounts::{AccountKind, ConnectionLabel};
use coffer_domain::identity::{Actor, Role, Scope, Via};
use coffer_domain::ids::{
    AccountId, AgentTokenId, ProviderAccountId, StatementImportId, StatementOperationId,
};
use coffer_domain::money::Currency;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, TransactionOrigin};
use coffer_server::ledger::accounts::{AccountPatch, AccountSource, NewAccountInput};
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{ImportError, ImportRequest, Target};
use coffer_server::testkit::unlimited_areas;
use coffer_store::{
    ConnectionStatus, ConnectionStatusChange, ImportedFields, NewConnection, NewSource,
    NewTransaction, PageRequest, ProviderAccountUpsert, contents_for_tests,
};
use jiff::civil::date;

use super::{COFFEE, LAYOUT, REFUND, STORE, World, counts, file, new_card, service, world};

pub(super) async fn account(world: &World, currency: &str) -> AccountId {
    account_of(world, AccountKind::CreditCard, currency).await
}

async fn account_of(world: &World, kind: AccountKind, currency: &str) -> AccountId {
    let input = NewAccountInput {
        name: "Card".into(),
        kind,
        currency: Currency::parse(currency).unwrap(),
        liquidity: None,
        include_in_net_worth: None,
        include_in_forecast: None,
        belongs_to: None,
        beneficiary: None,
        opening_balance: None,
    };
    let created = world
        .server
        .ledger
        .create_account(&world.alice, input, None);
    created.await.unwrap().id
}

/// A bank's account in dollars, bound to nothing.
pub(super) async fn bank_account(world: &World) -> ProviderAccountId {
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let connection = tx
        .insert_connection(NewConnection {
            provider: "testbank",
            label: ConnectionLabel::parse("Bank").unwrap(),
            owner: world.alice.member,
            credentials: vec![1, 2, 3],
            created_at: now,
        })
        .await
        .unwrap();
    let created = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection: connection.id,
            provider_account_id: "acct-1".into(),
            name: "Everyday".into(),
            institution: None,
            currency_raw: "USD".into(),
            kind_hint: None,
            balance: None,
            seen_at: now,
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    created.id
}

pub(super) fn conflict<T>(result: Result<T, ImportError>) -> &'static str {
    match result.err() {
        Some(ImportError::Sync(SyncError::Conflict(message))) => message,
        _ => "no conflict",
    }
}

pub(super) const BANK_FEEDS: &str =
    "A bank feeds this account, or did. A statement needs an account of its own.";

/// Stores a purchase of `into` with a record of `feed`; false if the schema refuses it.
async fn plant_record(world: &World, feed: ProviderAccountId, into: AccountId) -> bool {
    let mut tx = world.server.store.begin().await.unwrap();
    let feed = tx.get_provider_account(feed).await.unwrap();
    let fields = ImportedFields {
        posted_on: date(2026, 11, 30),
        transacted_on: None,
        pending: false,
        amount_minor: -100,
        description: Description::parse("PLANTED").unwrap(),
        payee: None,
        memo: None,
        buyer: None,
    };
    let purchase = tx
        .insert_transaction(NewTransaction {
            origin: TransactionOrigin::Imported,
            account: into,
            posted_on: fields.posted_on,
            transacted_on: None,
            pending: false,
            amount_minor: -100,
            currency: Currency::parse("USD").unwrap(),
            raw_description: fields.description.clone(),
            imported_payee: None,
            memo: None,
            buyer: None,
            notes: None,
            created_at: world.server.clock.now(),
        })
        .await
        .unwrap();
    let planted = tx
        .insert_source(NewSource {
            connection: feed.connection,
            provider_account: feed.id,
            provider_txn_id: "planted".into(),
            replaces: None,
            transaction: Some(purchase.id),
            fields,
            amount_raw: "1.00".into(),
            seen_at: world.server.clock.now(),
            dated_in: None,
            transacted_in: None,
            currency: None,
        })
        .await;
    if planted.is_ok() {
        tx.commit().await.unwrap();
    }
    planted.is_ok()
}

#[tokio::test]
async fn an_account_a_bank_feeds_takes_no_statement() {
    let world = world().await;
    let fed = account(&world, "USD").await;
    let bank = bank_account(&world).await;
    let bound = world.server.sync.bind(&world.alice, bank, fed).await;
    bound.unwrap();
    let text = file(&[STORE]);
    let into = Target::Account(fed);
    assert_eq!(
        conflict(world.preview(&text, Some(&into)).await),
        BANK_FEEDS
    );

    // Bound between the preview and the tap.
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: "",
        content: text.as_bytes(),
        into: into.clone(),
    };
    let import = world.imports.import(&world.alice, &LAYOUT, &request).await;
    assert_eq!(conflict(import), BANK_FEEDS);

    // The schema refuses the statement's binding, whatever the code does.
    let mut tx = world.server.store.begin().await.unwrap();
    let usd = Currency::parse("USD").unwrap();
    let now = world.server.clock.now();
    let owner = world.alice.member;
    let refused = tx.insert_statement_feed(fed, usd, owner, now).await;
    assert!(refused.is_err());
    drop(tx);

    // Once the bank is removed, what it brought still says it fed the account.
    assert!(plant_record(&world, bank, fed).await);
    let mut tx = world.server.store.begin().await.unwrap();
    let connection = tx.get_provider_account(bank).await.unwrap().connection;
    let removed = ConnectionStatusChange {
        status: ConnectionStatus::Removed,
        last_error: None,
        attempted_at: None,
        succeeded_at: None,
        at: now,
    };
    let removed = tx.update_connection_status(connection, removed).await;
    removed.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        conflict(world.preview(&text, Some(&into)).await),
        BANK_FEEDS
    );
}

#[tokio::test]
async fn an_account_statements_feed_takes_no_bank() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let bank = bank_account(&world).await;
    let refused = world.server.sync.bind(&world.alice, bank, card).await;
    let Err(SyncError::Conflict(message)) = refused else {
        panic!("a bank beside statements");
    };
    assert_eq!(
        message,
        "Statements feed this account. Undo its imports and delete what they kept, or choose \
         another account."
    );
    let mut tx = world.server.store.begin().await.unwrap();
    assert!(tx.bind_provider_account(bank, card).await.is_err());
    drop(tx);

    // Without a record of a statement, as once each import is undone, a bank may feed it. Then
    // the schema refuses a statement's record.
    let feed = world.feed(card).await;
    let store = &world.server.store;
    let id = feed.id.to_string();
    for forget in [
        "DELETE FROM statement_import_lines WHERE import_id IN \
             (SELECT id FROM statement_imports WHERE provider_account_ref = ?)",
        "DELETE FROM transaction_sources WHERE provider_account_ref = ?",
    ] {
        let forgotten = store.execute_unchecked_for_tests(forget, &id).await;
        forgotten.unwrap();
    }
    let bound = world.server.sync.bind(&world.alice, bank, card).await;
    bound.unwrap();
    assert!(!plant_record(&world, feed.id, card).await);
}

#[tokio::test]
async fn what_statements_feed_is_no_connection_to_manage() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let feed = world.feed(card).await;
    let (sync, alice) = (&world.server.sync, &world.alice);
    assert_eq!(sync.list_connections(alice).await.unwrap().len(), 0);
    let listed = sync.list_provider_accounts(alice, false).await.unwrap();
    assert_eq!(listed.len(), 0);
    let page = PageRequest::default();
    let answers = [
        sync.list_runs(alice, feed.connection, &page).await.err(),
        sync.remove_connection(alice, feed.connection).await.err(),
        sync.dismiss_provider_account(alice, feed.id).await.err(),
        sync.bind(alice, feed.id, card).await.err(),
        sync.unbind_preview(alice, feed.id).await.err(),
        sync.unbind(alice, feed.id, card).await.err(),
    ];
    for (at, answer) in answers.iter().enumerate() {
        assert!(matches!(answer, Some(SyncError::NotFound)), "answer {at}");
    }
    // Purchases can still be entered by hand.
    let view = world.server.ledger.get_account(alice, card).await.unwrap();
    assert_eq!(view.source, AccountSource::Manual);
}

#[tokio::test]
async fn an_agent_never_imports_or_undoes() {
    let world = world().await;
    let agent = Actor {
        member: world.alice.member,
        role: Role::Admin,
        via: Via::Agent {
            token: AgentTokenId::new(),
            scope: Scope::Admin,
            areas: unlimited_areas(Scope::Admin),
        },
    };
    let text = file(&[STORE]);
    let preview = world
        .imports
        .preview(&agent, &LAYOUT, text.as_bytes(), None);
    let denied = |err| matches!(err, Some(ImportError::Sync(SyncError::Denied(_))));
    assert!(denied(preview.await.err()));
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: "",
        content: b"not even a file",
        into: new_card(),
    };
    let import = world.imports.import(&agent, &LAYOUT, &request).await;
    assert!(denied(import.err()));
    let unknown = StatementImportId::new();
    let preview = world.imports.undo_preview(&agent, unknown).await;
    assert!(denied(preview.err()));
    let undone = world.imports.undo(&agent, unknown, "").await;
    assert!(denied(undone.err()));
    let receipt = world.imports.get(&agent, unknown).await;
    assert!(denied(receipt.err()));
    let listed = world.imports.list(&agent, &PageRequest::default()).await;
    assert!(matches!(listed.err(), Some(SyncError::Denied(_))));
    assert_eq!(world.accounts().await, 0);
}

#[tokio::test]
async fn an_account_that_cannot_take_the_file_is_refused() {
    let world = world().await;
    let text = file(&[STORE]);
    let euros = Target::Account(account(&world, "EUR").await);
    assert_eq!(
        conflict(world.preview(&text, Some(&euros)).await),
        "the statement is in another currency than the account"
    );
    let closed = account(&world, "USD").await;
    let patch = AccountPatch {
        closed: Some(true),
        ..AccountPatch::default()
    };
    let ledger = &world.server.ledger;
    let patched = ledger.update_account(&world.alice, closed, patch).await;
    patched.unwrap();
    let closed = Target::Account(closed);
    assert_eq!(
        conflict(world.preview(&text, Some(&closed)).await),
        "the account is closed"
    );
    let unknown = Target::Account(AccountId::new());
    let missing = world.preview(&text, Some(&unknown)).await;
    let missing = matches!(missing, Err(ImportError::Sync(SyncError::NotFound)));
    assert!(missing);
    let unread = world.preview("a,b\n1,2\n", None).await;
    assert!(matches!(unread, Err(ImportError::Refused(_))));
}

#[tokio::test]
async fn a_preview_that_no_longer_holds_is_refused() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    let text = file(&[STORE, COFFEE]);
    let plan = world.preview(&text, Some(&card)).await.unwrap().plan;
    world.import(&file(&[STORE]), &card).await;
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &plan,
        content: text.as_bytes(),
        into: card,
    };
    let stale = world.imports.import(&world.alice, &LAYOUT, &request).await;
    assert!(matches!(stale, Err(ImportError::PlanChanged)));
    assert_eq!(world.spent(account).await, 1650);
}

#[tokio::test]
async fn imports_list_so_many_records_and_no_more() {
    let mut world = world().await;
    world.imports = service(&world.server).with_limits(Duration::from_secs(10), 3);
    let account = world.card(&[COFFEE, STORE]).await;
    let card = Target::Account(account);
    let operation = StatementOperationId::new();
    let both = file(&[COFFEE, REFUND]);
    let refused = world.try_import(operation, &both, &card).await;
    assert_eq!(
        conflict(refused),
        "Undo older imports first: coffer keeps no more of them."
    );
    world.import(&file(&[REFUND]), &card).await;
    assert_eq!(world.purchases(account).await.len(), 3);
}

#[tokio::test]
async fn only_a_credit_card_takes_its_first_statement() {
    let world = world().await;
    let text = file(&[STORE]);
    for kind in [
        AccountKind::Checking,
        AccountKind::Savings,
        AccountKind::Loan,
    ] {
        let into = Target::Account(account_of(&world, kind, "USD").await);
        let refused = "a statement goes to a credit card account";
        let preview = world.preview(&text, Some(&into)).await;
        assert_eq!(conflict(preview), refused, "{kind:?}");
        // Sent without a preview, or a card until just before.
        let request = ImportRequest {
            operation: StatementOperationId::new(),
            plan: "",
            content: text.as_bytes(),
            into,
        };
        let import = world.imports.import(&world.alice, &LAYOUT, &request).await;
        assert_eq!(conflict(import), refused, "{kind:?}");
    }

    // One that took statements before goes on taking them, whatever it is called since.
    let card = world.card(&[COFFEE]).await;
    let patch = AccountPatch {
        kind: Some(AccountKind::Checking),
        ..AccountPatch::default()
    };
    let ledger = &world.server.ledger;
    let patched = ledger.update_account(&world.alice, card, patch).await;
    patched.unwrap();
    let done = world.import(&text, &Target::Account(card)).await;
    assert_eq!(counts(&done), [1, 0, 0]);
}

#[tokio::test]
async fn a_new_accounts_name_is_checked_before_the_tap() {
    let world = world().await;
    let text = file(&[STORE]);
    let named = |name: &str| Target::New { name: name.into() };
    for (case, name) in [
        ("empty", String::new()),
        ("spaces", "  ".into()),
        ("a control character", "Apple\u{7}Card".into()),
        ("too long", "a".repeat(101)),
    ] {
        let refused = world.preview(&text, Some(&named(&name))).await;
        let invalid = matches!(refused, Err(ImportError::Sync(SyncError::Invalid(_))));
        assert!(invalid, "{case}");
    }
    // The name shown is the one it will have.
    let into = named(" Our card ");
    let shown = world.preview(&text, Some(&into)).await.unwrap();
    let account = world.import(&text, &into).await.receipt.account;
    let ledger = &world.server.ledger;
    let created = ledger.get_account(&world.alice, account).await.unwrap();
    assert_eq!(shown.account_name, created.name);
}

/// Everything the database holds, but the countdown.
pub(super) async fn contents(world: &World) -> Vec<String> {
    let path = world.server.config.database_path();
    let mut contents = contents_for_tests(&path).await.unwrap();
    contents.retain(|line| !line.starts_with("injected_countdown:"));
    contents
}

#[tokio::test]
async fn a_failure_at_any_write_leaves_nothing() {
    let world = world().await;
    let store = &world.server.store;
    let tipped = COFFEE.replace("4.50", "5.40");
    let second = file(&[&tipped, STORE]);
    let mut into = new_card();
    // Into a new account, then into it again: a line that resembles one there, and one that a
    // purchase entered by hand may be.
    for (text, expected) in [(file(&[COFFEE]), [1, 0, 0]), (second, [2, 0, 0])] {
        store.fail_a_write_for_tests(None).await.unwrap();
        let before = contents(&world).await;
        let mut writes = 0;
        let done = loop {
            store.fail_a_write_for_tests(Some(writes)).await.unwrap();
            let operation = StatementOperationId::new();
            match world.try_import(operation, &text, &into).await {
                Ok(done) => break done,
                Err(_) => assert!(contents(&world).await == before, "write {writes}"),
            }
            writes += 1;
            assert!(writes < 100, "an import that never ends");
        };
        assert_eq!(counts(&done), expected);
        assert!(writes >= 10, "{writes} writes");
        // The last write is the audit entry: had its failure been passed over, it would be missing.
        let id = done.receipt.id.to_string();
        let held = contents(&world).await.into_iter();
        let audited = held.filter(|line| line.starts_with("audit") && line.contains(&id));
        assert_eq!(audited.count(), 1);
        store.fail_a_write_for_tests(None).await.unwrap();
        let account = done.receipt.account;
        into = Target::Account(account);
        world.enter(account, date(2026, 11, 30), -1200).await;
    }
}
