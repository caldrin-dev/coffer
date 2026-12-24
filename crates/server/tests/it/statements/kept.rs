//! What an import leaves as it was (§5 and §7): what people did to the purchases it changes, what
//! rules may not touch, net worth, and the logs, which never say what a file holds.

use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{AccountId, CategoryId, StatementOperationId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::rules::RuleMatchKind;
use coffer_domain::transactions::{
    Buyer, CategoryKind, Notes, ReviewStatus, SplitInput, TransactionFlag,
};
use coffer_server::ledger::accounts::{NewAccountInput, OpeningBalance};
use coffer_server::ledger::categories::{CategoryGroupInput, CategoryInput};
use coffer_server::ledger::rules::RuleInput;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::sync::statements::{ChangedLines, ImportError, ImportRequest, Target};
use coffer_server::testkit::{captured_log_text, log_marker};
use coffer_store::TransactionRecord;
use jiff::civil::date;

use super::guards::{account, contents};
use super::{COFFEE, LAYOUT, STORE, World, counts, file, new_card, world};

const TAXI: &str = "2026-11-20,2026-11-21,TAXI,,Bought,8.00,Ada";

async fn category(world: &World, name: &str) -> CategoryId {
    let ledger = &world.server.ledger;
    let group = CategoryGroupInput {
        name: format!("{name} group"),
        position: None,
    };
    let group = ledger.create_category_group(&world.alice, group, None);
    let input = CategoryInput {
        group: group.await.unwrap().id,
        name: name.into(),
        kind: CategoryKind::Expense,
        position: None,
    };
    let created = ledger.create_category(&world.alice, input, None).await;
    created.unwrap().id
}

fn part(category: CategoryId, minor_units: i64) -> SplitInput {
    SplitInput {
        category,
        minor_units,
        goal: None,
    }
}

impl World {
    async fn patch(&self, transaction: TransactionId, patch: TransactionPatch) {
        let ledger = &self.server.ledger;
        let patched = ledger.update_transaction(&self.alice, transaction, patch);
        patched.await.unwrap();
    }

    /// Imports `rows`, whose changed lines replace what is there.
    async fn replace(&self, rows: &[&str], account: AccountId) -> [u32; 4] {
        let operation = StatementOperationId::new();
        let choice = Some(ChangedLines::Replace);
        let into = Target::Account(account);
        let done = self.try_import(operation, &file(rows), choice, &into).await;
        counts(&done.unwrap())
    }
}

#[tokio::test]
async fn replacing_keeps_splits_categories_reviews_and_links() {
    let world = world().await;
    let (food, home) = (
        category(&world, "Food").await,
        category(&world, "Home").await,
    );
    let card = world.card(&[TAXI, COFFEE, STORE]).await;
    let before = world.purchases(card).await;
    let [taxi, coffee, store] = [before[0].id, before[1].id, before[2].id];
    let other = account(&world, "USD").await;
    let repaid = world.enter(other, date(2026, 11, 21), 800).await;
    let ledger = &world.server.ledger;
    let link = ledger.create_transfer_link(&world.alice, taxi, repaid, None);
    let link = link.await.unwrap();
    let filed = TransactionPatch {
        splits: Some(vec![part(food, -450)]),
        ..TransactionPatch::default()
    };
    world.patch(coffee, filed).await;
    let worked_on = TransactionPatch {
        splits: Some(vec![part(food, -700), part(home, -500)]),
        payee: Patch::Set("The corner shop".into()),
        notes: Patch::Set("for the party".into()),
        assignee: Patch::Set(world.alice.member),
        review: Some(ReviewStatus::Reviewed),
        ..TransactionPatch::default()
    };
    world.patch(store, worked_on).await;
    let before = world.purchases(card).await;

    let rows = [
        &*TAXI.replace("11-21", "11-22"),
        &COFFEE.replace("4.50", "5.40"),
        &STORE.replace("12.00", "14.40"),
    ];
    assert_eq!(world.replace(&rows, card).await, [0, 3, 0, 0]);
    let after = world.purchases(card).await;
    let ids: Vec<_> = after.iter().map(|one| one.id).collect();
    assert_eq!(ids, [taxi, coffee, store]);
    assert_eq!(after[0].posted_on, date(2026, 11, 22));
    let side = after[0].transfer_link.as_ref().unwrap();
    assert_eq!(side.id, link.id);
    // The one split follows the amount. Several stay, and the purchase says they don't fit.
    assert_eq!(after[1].amount_minor, -540);
    let splits: Vec<_> = after[1].splits.iter().map(|one| one.minor_units).collect();
    assert_eq!(splits, [-540]);
    assert_eq!(after[1].splits[0].category, food);
    assert_eq!(after[2].amount_minor, -1440);
    assert_eq!(after[2].splits, before[2].splits);
    assert_eq!(after[2].flags, [TransactionFlag::SplitMismatch]);
    assert_eq!(after[2].payee, before[2].payee);
    assert_eq!(after[2].notes, before[2].notes);
    assert_eq!(after[2].assignee, before[2].assignee);
    assert_eq!(after[2].review, ReviewStatus::Reviewed);
    assert_eq!(after[2].reviewed, before[2].reviewed);
}

#[tokio::test]
async fn replacing_a_purchase_entered_by_hand_keeps_it_the_persons() {
    let world = world().await;
    let card = world.card(&[COFFEE]).await;
    let entered = world.enter(card, date(2026, 11, 30), -1200).await;
    world.note(entered, "by hand").await;
    world.import(&file(&[STORE]), &Target::Account(card)).await;
    let line = world.purchases(card).await[1].id;
    let ledger = &world.server.ledger;
    let kept = ledger.merge(&world.alice, entered, line, false).await;
    assert_eq!(kept.unwrap().id, entered);

    let tipped = STORE.replace("12.00", "14.40");
    assert_eq!(world.replace(&[&tipped], card).await, [0, 1, 0, 0]);
    let after = &world.purchases(card).await[1];
    assert_eq!((after.id, after.amount_minor), (entered, -1440));
    assert!(after.entered_by_hand);
    assert_eq!(after.notes, Some(Notes::parse("by hand").unwrap()));
    assert_eq!(after.sources.len(), 2);
}

fn buyer(one: &TransactionRecord) -> Option<&str> {
    one.buyer.as_ref().map(Buyer::as_str)
}

#[tokio::test]
async fn a_replaced_line_names_the_new_buyer() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let other = STORE.replace("Ada", "Bea  B");
    assert_eq!(world.replace(&[&other], card).await, [0, 1, 0, 0]);
    let after = &world.purchases(card).await[0];
    assert_eq!((buyer(after), &after.memo), (Some("Bea  B"), &None));
    let mut named: Vec<_> = after.sources.iter().map(|one| &one.fields.buyer).collect();
    named.sort_by_key(|one| one.as_ref().map(Buyer::as_str));
    let named: Vec<_> = named.into_iter().flatten().map(Buyer::as_str).collect();
    assert_eq!(named, ["Ada", "Bea  B"]);
    let compared = contents(&world).await;
    let compared = compared
        .iter()
        .any(|line| line.starts_with("transactions:") && line.contains("bea b"));
    assert!(compared, "the key follows the buyer");
}

#[tokio::test]
async fn a_purchase_a_person_entered_has_a_buyer_only_while_it_holds_a_line() {
    let world = world().await;
    let card = world.card(&[COFFEE]).await;
    let entered = world.enter(card, date(2026, 11, 30), -1200).await;
    world.import(&file(&[STORE]), &Target::Account(card)).await;
    let line = world.purchases(card).await[1].id;
    let ledger = &world.server.ledger;
    let merged = ledger.merge(&world.alice, entered, line, false).await;
    merged.unwrap();
    let store = &world.server.store;
    let held = store.get_transaction(entered).await.unwrap();
    assert_eq!(buyer(&held), Some("Ada"));

    let record = held.sources[0].id;
    let parted = ledger.unmerge(&world.alice, entered, record, None).await;
    let parted = store.get_transaction(parted.unwrap().id).await.unwrap();
    assert_eq!(buyer(&parted), Some("Ada"));
    let entered = store.get_transaction(entered).await.unwrap();
    assert_eq!(buyer(&entered), None);
}

#[tokio::test]
async fn rules_fill_new_lines_and_no_replaced_one() {
    let world = world().await;
    let food = category(&world, "Food").await;
    let rule = RuleInput {
        match_kind: RuleMatchKind::Contains,
        pattern: "ACME".into(),
        account: None,
        amount: None,
        category: Some(food),
        assignee: None,
        position: None,
        enabled: None,
    };
    let ledger = &world.server.ledger;
    let rule = ledger.create_rule(&world.alice, rule, None).await;
    rule.unwrap();
    let card = world.card(&[COFFEE, STORE]).await;
    let filed = world.purchases(card).await;
    assert_eq!(filed[0].splits, []);
    let categories: Vec<_> = filed[1].splits.iter().map(|one| one.category).collect();
    assert_eq!(categories, [food]);
    assert_eq!(filed[1].review, ReviewStatus::Unreviewed);

    let renamed = COFFEE.replace("COFFEE", "ACME COFFEE");
    assert_eq!(world.replace(&[&renamed], card).await, [0, 1, 0, 0]);
    let after = &world.purchases(card).await[0];
    assert_eq!(after.raw_description.as_str(), "ACME COFFEE");
    assert_eq!(after.splits, []);
}

#[tokio::test]
async fn an_import_changes_no_balance() {
    let world = world().await;
    let input = NewAccountInput {
        name: "Card".into(),
        kind: AccountKind::CreditCard,
        currency: Currency::parse("USD").unwrap(),
        liquidity: None,
        include_in_net_worth: None,
        include_in_forecast: None,
        belongs_to: None,
        beneficiary: None,
        opening_balance: Some(OpeningBalance {
            on: date(2026, 11, 1),
            minor_units: -10_000,
        }),
    };
    let ledger = &world.server.ledger;
    let card = ledger.create_account(&world.alice, input, None).await;
    let card = card.unwrap().id;
    let balances = async || -> Vec<String> {
        let mut held = contents(&world).await;
        held.retain(|line| {
            line.starts_with("balance_snapshots:") || line.starts_with("account_daily_values:")
        });
        held
    };
    let before = balances().await;
    assert!(!before.is_empty(), "the opening balance");
    let into = Target::Account(card);
    let done = world.import(&file(&[COFFEE, STORE]), &into).await;
    assert_eq!(counts(&done), [2, 0, 0, 0]);
    let unchanged = balances().await == before;
    assert!(unchanged, "an import changed a balance");
}

#[tokio::test]
async fn no_log_or_error_says_what_a_file_holds() {
    let world = world().await;
    let secrets = ["QUOKKA", "Wombat", "Numbat", "7319", "73.19", "Bandicoot"];
    let line = "2026-11-29,2026-11-30,QUOKKA,Wombat,Bought,73.19,Numbat";
    let marker = log_marker();
    let text = file(&[line]);
    let into = Target::New {
        name: "Bandicoot".into(),
    };
    let done = world.import(&text, &into).await;
    let card = Target::Account(done.receipt.account);
    world.import(&text, &card).await;

    let changed = file(&[&line.replace("11-30", "12-01")]);
    let preview = world.preview(&changed, Some(&card)).await.unwrap();
    let mut said = vec![format!("{preview:?} {done:?}")];
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: "",
        content: changed.as_bytes(),
        changed: None,
        picks: &[],
        into: card.clone(),
    };
    let import = async |request: ImportRequest<'_>| -> ImportError {
        let refused = world.imports.import(&world.alice, &LAYOUT, &request).await;
        refused.unwrap_err()
    };
    let unread = file(&[&line.replace("Bought", "Numbat")]);
    let errors = [
        import(request.clone()).await,
        import(ImportRequest {
            plan: &preview.plan,
            ..request.clone()
        })
        .await,
        import(ImportRequest {
            content: unread.as_bytes(),
            ..request
        })
        .await,
    ];
    assert!(matches!(
        errors,
        [
            ImportError::PlanChanged,
            ImportError::ChoiceNeeded,
            ImportError::Refused(_)
        ]
    ));
    said.extend(errors.iter().map(|one| format!("{one} {one:?}")));
    // Only this one names the account, for the person who may write in every one.
    let elsewhere = world.preview(&text, Some(&new_card())).await.unwrap();
    let elsewhere = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &elsewhere.plan,
        content: text.as_bytes(),
        changed: None,
        picks: &[],
        into: new_card(),
    };
    assert!(matches!(
        import(elsewhere).await,
        ImportError::AlreadyIn { .. }
    ));

    let log = captured_log_text();
    let (_, log) = log.split_once(&marker).expect("the marker is still there");
    assert!(log.contains("statement imported"));
    said.push(log.to_owned());
    for (at, one) in said.iter().enumerate() {
        let held = secrets.iter().position(|secret| one.contains(secret));
        assert_eq!(held, None, "text {at}");
    }
}
