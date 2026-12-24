//! Bringing in a card statement (the statement import design, §3, §5 and §7), against a made-up
//! layout: a file shared again and again, overlapping or not, lands once.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

mod changed;
mod guards;
mod kept;
mod large;
mod races;

use std::time::Duration;

use coffer_domain::audit::AuditActor;
use coffer_domain::identity::{Actor, Role, Via};
use coffer_domain::ids::{AccountId, StatementOperationId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::policy::AccountScope;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Buyer, Description, Notes, Payee, TransactionOrigin};
use coffer_server::statement::{DateForm, DateOrder, Flow, Layout, Sign, TypeRow};
use coffer_server::sync::statements::{
    ChangedLines, ImportError, ImportRequest, Imported, Preview, StatementImports, Target,
};
use coffer_server::testkit::{TestServer, session_of};
use coffer_store::{
    AuditFilter, NewTransaction, PageRequest, ProviderAccountRecord, TransactionRecord,
    UserFieldChanges,
};
use jiff::civil::{Date, date};

const LAYOUT: Layout = Layout {
    made_on: "Made On",
    cleared_on: "Settled On",
    description: "Wording",
    merchant: "Shop",
    kind: "Kind",
    amount: "Sum",
    amount_before: "Sum [",
    amount_after: "]",
    buyer: "Holder",
    date_form: DateForm {
        order: DateOrder::YearMonthDay,
        separator: '-',
    },
    types: &[
        TypeRow {
            word: "Bought",
            sign: Sign::Positive,
            flow: Flow::Out,
        },
        TypeRow {
            word: "Returned",
            sign: Sign::Negative,
            flow: Flow::In,
        },
    ],
};

/// A file of `rows` in dollars.
fn file(rows: &[&str]) -> String {
    let header = "Made On,Settled On,Wording,Shop,Kind,Sum [USD],Holder";
    format!("{header}\n{}\n", rows.join("\n"))
}

const STORE: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,12.00,Ada";
const COFFEE: &str = "2026-11-28,2026-11-29,COFFEE,Cup,Bought,4.50,Ada";
const REFUND: &str = "2026-12-01,2026-12-02,ACME REFUND,,Returned,-3.25,";
const OPEN: &str = "2026-12-02,,NOT YET,,Bought,9.99,Ada";

struct World {
    server: TestServer,
    alice: Actor,
    imports: StatementImports,
}

async fn world() -> World {
    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(session_of(member)),
    };
    let imports = service(&server);
    World {
        server,
        alice,
        imports,
    }
}

fn service(server: &TestServer) -> StatementImports {
    StatementImports::new(
        server.store.clone(),
        server.clock.clone(),
        server.access.clone(),
        server.config.default_timezone.clone(),
    )
}

fn new_card() -> Target {
    Target::New {
        name: "Apple Card".into(),
    }
}

impl World {
    async fn preview(&self, text: &str, into: Option<&Target>) -> Result<Preview, ImportError> {
        let content = text.as_bytes();
        self.imports
            .preview(&self.alice, &LAYOUT, content, into)
            .await
    }

    /// Previews `text`, then imports it as `operation`.
    async fn try_import(
        &self,
        operation: StatementOperationId,
        text: &str,
        changed: Option<ChangedLines>,
        into: &Target,
    ) -> Result<Imported, ImportError> {
        let plan = self.preview(text, Some(into)).await?.plan;
        let request = ImportRequest {
            operation,
            plan: &plan,
            content: text.as_bytes(),
            changed,
            into: into.clone(),
        };
        self.imports.import(&self.alice, &LAYOUT, &request).await
    }

    async fn import(&self, text: &str, into: &Target) -> Imported {
        self.try_import(StatementOperationId::new(), text, None, into)
            .await
            .unwrap()
    }

    /// Imports `rows` into a new card.
    async fn card(&self, rows: &[&str]) -> AccountId {
        self.import(&file(rows), &new_card()).await.receipt.account
    }

    async fn feed(&self, account: AccountId) -> ProviderAccountRecord {
        let mut tx = self.server.store.begin_read().await.unwrap();
        tx.statement_feed(account).await.unwrap().unwrap()
    }

    /// The purchases of `account` that hold a statement record, by day, wording and amount.
    async fn purchases(&self, account: AccountId) -> Vec<TransactionRecord> {
        let feed = self.feed(account).await.id;
        let mut tx = self.server.store.begin_read().await.unwrap();
        let mut found = tx.transactions_fed_by(feed).await.unwrap();
        found.sort_by_key(|one| {
            let wording = one.raw_description.as_str().to_owned();
            (one.posted_on, wording, one.amount_minor)
        });
        found
    }

    /// The same as text: the day made, the day cleared, the amount, the wording and how many
    /// records it holds.
    async fn shown(&self, account: AccountId) -> Vec<String> {
        let purchases = self.purchases(account).await;
        let text = |one: &TransactionRecord| {
            format!(
                "{} {} {} {} {}",
                one.transacted_on.unwrap(),
                one.posted_on,
                one.amount_minor,
                one.raw_description.as_str(),
                one.sources.len()
            )
        };
        purchases.iter().map(text).collect()
    }

    async fn spent(&self, account: AccountId) -> i64 {
        let purchases = self.purchases(account).await;
        -purchases.iter().map(|one| one.amount_minor).sum::<i64>()
    }

    async fn note(&self, transaction: TransactionId, text: &str) {
        let now = self.server.clock.now();
        let mut tx = self.server.store.begin().await.unwrap();
        let changes = UserFieldChanges {
            notes: Some(Some(Notes::parse(text).unwrap())),
            ..UserFieldChanges::new(now)
        };
        tx.update_user_fields(transaction, changes).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// A purchase entered by hand.
    async fn enter(&self, account: AccountId, on: Date, amount_minor: i64) -> TransactionId {
        let mut tx = self.server.store.begin().await.unwrap();
        let entered = tx
            .insert_transaction(NewTransaction {
                origin: TransactionOrigin::Manual,
                account,
                posted_on: on,
                transacted_on: None,
                pending: false,
                amount_minor,
                currency: Currency::parse("USD").unwrap(),
                raw_description: Description::parse("by hand").unwrap(),
                imported_payee: None,
                memo: None,
                buyer: None,
                notes: None,
                created_at: self.server.clock.now(),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        entered.id
    }

    /// Marks an import undone, as an undo that kept every purchase leaves it.
    async fn plant_undo(&self, import: &Imported) {
        let sql = "UPDATE statement_imports SET undone_at = 1, undone_by = member_id WHERE id = ?";
        let id = import.receipt.id.to_string();
        let planted = self.server.store.execute_unchecked_for_tests(sql, &id);
        planted.await.unwrap();
    }

    async fn accounts(&self) -> usize {
        let all = AccountScope::All;
        let found = self.server.store.list_accounts(&all, true).await.unwrap();
        found.len()
    }
}

/// New, replaced, already there, not final.
fn counts(import: &Imported) -> [u32; 4] {
    let receipt = &import.receipt;
    let counts = [
        receipt.new,
        receipt.replaced,
        receipt.already_there,
        receipt.not_final,
    ];
    assert_eq!(receipt.listed, counts.iter().sum::<u32>());
    counts
}

#[tokio::test]
async fn a_file_lands_once_however_often_it_is_shared() {
    let world = world().await;
    let november = file(&[STORE, COFFEE, OPEN]);

    let preview = world.preview(&november, None).await.unwrap();
    assert_eq!(preview.account, None);
    assert_eq!(preview.account_name, "Apple Card");
    let (from, until) = (date(2026, 11, 29), date(2026, 11, 30));
    assert_eq!((preview.from, preview.until), (from, until));
    assert_eq!((preview.listed, preview.already_there), (3, 0));
    assert_eq!((preview.to_add, preview.not_final), (2, 1));
    assert!(preview.changed.is_none() && !preview.looks_like_another);

    let first = world.import(&november, &new_card()).await;
    assert_eq!(counts(&first), [2, 0, 0, 1]);
    assert!(!first.known);
    let account = first.receipt.account;
    let card = Target::Account(account);
    let landed = [
        "2026-11-28 2026-11-29 -450 COFFEE 1",
        "2026-11-29 2026-11-30 -1200 ACME STORE 1",
    ];
    assert_eq!(world.shown(account).await, landed);

    let again = world.import(&november, &card).await;
    assert!(again.known);
    assert_eq!(again.receipt, first.receipt);

    // The lines in another order, one fewer, then one more: only that one is added.
    let fewer = world.import(&file(&[COFFEE]), &card).await;
    assert_eq!(counts(&fewer), [0, 0, 1, 0]);
    let more = file(&[REFUND, COFFEE, STORE]);
    let preview = world.preview(&more, None).await.unwrap();
    assert_eq!(preview.account, Some(account));
    assert_eq!((preview.already_there, preview.to_add), (2, 1));
    let more = world.import(&more, &card).await;
    assert_eq!(counts(&more), [1, 0, 2, 0]);
    let refund = "2026-12-01 2026-12-02 325 ACME REFUND 1";
    assert_eq!(world.shown(account).await, [landed[0], landed[1], refund]);
    assert_eq!(world.accounts().await, 1);

    let purchases = world.purchases(account).await;
    let store = &purchases[1];
    let payee = store.imported_payee.as_ref().map(Payee::as_str);
    let buyer = store.buyer.as_ref().map(Buyer::as_str);
    assert_eq!((payee, buyer), (Some("Acme"), Some("Ada")));
    assert_eq!(store.sources[0].fields.buyer, store.buyer);
    assert_eq!((&store.memo, &store.sources[0].fields.memo), (&None, &None));
    assert_eq!(purchases[2].imported_payee, None);
    assert_eq!(purchases[2].buyer, None);
}

#[tokio::test]
async fn an_import_is_audited_by_the_person() {
    let world = world().await;
    let done = world.import(&file(&[STORE, OPEN]), &new_card()).await;
    let filter = AuditFilter {
        entity_type: Some("statement_import".into()),
        ..AuditFilter::default()
    };
    let page = PageRequest::default();
    let events = world.server.store.list_audit(&filter, &page).await.unwrap();
    let [event] = events.items.as_slice() else {
        panic!("one entry");
    };
    assert_eq!(event.action, "statement.import");
    assert_eq!(event.entity_id, done.receipt.id.to_string());
    let person = AuditActor::Member {
        member: world.alice.member,
        agent: None,
    };
    assert_eq!(event.actor, person);
}

/// Files in turn, then how many coffees there are after each.
struct Twins<'a> {
    name: &'a str,
    files: Vec<Vec<&'a str>>,
    coffees: Vec<usize>,
}

#[tokio::test]
async fn identical_purchases_are_counted() {
    let two = vec![COFFEE, COFFEE];
    let bea = COFFEE.replace("Ada", "Bea");
    let bea = bea.as_str();
    let cases = [
        Twins {
            name: "2, the same with another line, 1",
            files: vec![two.clone(), vec![COFFEE, STORE, COFFEE], vec![COFFEE]],
            coffees: vec![2, 2, 2],
        },
        Twins {
            name: "1, then 2",
            files: vec![vec![COFFEE], two.clone()],
            coffees: vec![1, 2],
        },
        Twins {
            name: "3, 1, 2, 4",
            files: vec![vec![COFFEE; 3], vec![COFFEE], two, vec![COFFEE; 4]],
            coffees: vec![3, 3, 3, 4],
        },
        Twins {
            name: "two buyers",
            files: vec![vec![COFFEE, bea], vec![bea]],
            coffees: vec![2, 2],
        },
        Twins {
            name: "each file lists one twin, then one lists both",
            files: vec![
                vec![COFFEE],
                vec![COFFEE, STORE],
                vec![COFFEE, COFFEE, STORE],
            ],
            coffees: vec![1, 1, 2],
        },
    ];
    for case in cases {
        let world = world().await;
        let mut into = new_card();
        let mut found = Vec::new();
        for rows in &case.files {
            let done = world.import(&file(rows), &into).await;
            let account = done.receipt.account;
            into = Target::Account(account);
            let shown = world.shown(account).await;
            found.push(shown.iter().filter(|one| one.contains("COFFEE")).count());
        }
        assert_eq!(found, case.coffees, "{}", case.name);
    }
}

#[tokio::test]
async fn asking_again_answers_the_same_receipt() {
    let world = world().await;
    let text = file(&["2026-11-29,2026-11-30,SOFA,Sofas,Bought,600.00,Ada"]);
    let operation = StatementOperationId::new();
    let first = world.try_import(operation, &text, None, &new_card()).await;
    let first = first.unwrap();
    let account = first.receipt.account;

    // The answer was lost, and someone undid it before the phone tried again.
    let retry = world.try_import(operation, &text, None, &new_card()).await;
    assert_eq!(retry.unwrap().receipt, first.receipt);
    world.plant_undo(&first).await;
    let retry = world.try_import(operation, &text, None, &new_card()).await;
    let retry = retry.unwrap();
    assert!(retry.known && retry.receipt.undone_at.is_some());
    assert_eq!(world.accounts().await, 1);

    // Shared again after the undo, it is a new import.
    let card = Target::Account(account);
    let anew = world.import(&text, &card).await;
    assert!(!anew.known && anew.receipt.id != first.receipt.id);
    assert_eq!(world.spent(account).await, 60_000);

    let other = file(&[STORE]);
    let reused = world.try_import(operation, &other, None, &card).await;
    assert!(matches!(reused, Err(ImportError::OperationReused)));
    let operation = StatementOperationId::new();
    let second = world.try_import(operation, &text, None, &new_card()).await;
    let Err(ImportError::AlreadyIn {
        account: held,
        name,
    }) = second
    else {
        panic!("one file is in one account");
    };
    assert_eq!((held, name.as_str()), (account, "Apple Card"));
    assert_eq!(world.accounts().await, 1);
    assert_eq!(world.spent(account).await, 60_000);
}

#[tokio::test]
async fn one_import_runs_at_a_time() {
    let world = world().await;
    let imports = service(&world.server).with_limits(Duration::from_millis(200), 10);
    let (one, two) = (file(&[STORE]), file(&[COFFEE]));
    let plans = [
        world.preview(&one, None).await.unwrap().plan,
        world.preview(&two, None).await.unwrap().plan,
    ];
    let [one, two] = [(&one, &plans[0]), (&two, &plans[1])].map(|(text, plan)| ImportRequest {
        operation: StatementOperationId::new(),
        plan,
        content: text.as_bytes(),
        changed: None,
        into: new_card(),
    });
    // Whichever comes first waits for this write, and the other one for it.
    let held = world.server.store.begin().await.unwrap();
    let mut first = Box::pin(imports.import(&world.alice, &LAYOUT, &one));
    let mut second = Box::pin(imports.import(&world.alice, &LAYOUT, &two));
    let (refused, running) = tokio::select! {
        refused = &mut first => (refused, second),
        refused = &mut second => (refused, first),
    };
    assert!(matches!(refused, Err(ImportError::Busy)));
    drop(held);
    assert_eq!(counts(&running.await.unwrap()), [1, 0, 0, 0]);
}
