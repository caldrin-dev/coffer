//! What an import leaves as it was (§5 and §7): the purchases already there with all that people
//! did to them, what rules may not touch, net worth, and the logs, which never say what a file
//! holds. And what stays when a person merges a purchase with its correction.

use coffer_domain::accounts::AccountKind;
use coffer_domain::buyers::{BuyerIs, BuyerScope};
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
use coffer_server::sync::statements::{ImportError, ImportRequest, Receipt, Target};
use coffer_server::testkit::{captured_log_text, log_marker};
use coffer_store::TransactionRecord;
use jiff::civil::date;

use super::guards::{account, contents};
use super::{COFFEE, LAYOUT, STORE, World, counts, file, new_card, world};

const TAXI: &str = "2026-11-20,2026-11-21,TAXI,,Bought,8.00,Ada";

pub(super) async fn category(world: &World, name: &str) -> CategoryId {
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

pub(super) fn part(category: CategoryId, minor_units: i64) -> SplitInput {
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

    /// Imports `rows`, all new and each resembling one purchase, and says which they became, in
    /// the order of [`World::purchases`]. Those already there are as they were.
    async fn land_beside(&self, rows: &[&str], account: AccountId) -> Vec<TransactionRecord> {
        let before = self.purchases(account).await;
        let into = Target::Account(account);
        let done = self.import(&file(rows), &into).await.receipt;
        let lines = u32::try_from(rows.len()).unwrap();
        assert_eq!((done.new, done.to_check), (lines, lines));
        let (old, new): (Vec<_>, Vec<_>) = self
            .purchases(account)
            .await
            .into_iter()
            .partition(|one| before.iter().any(|old| old.id == one.id));
        assert!(old == before, "an import changed a purchase");
        new
    }
}

#[tokio::test]
async fn a_correction_merged_keeps_splits_categories_reviews_and_links() {
    let world = world().await;
    let (food, home) = (
        category(&world, "Food").await,
        category(&world, "Home").await,
    );
    let card = world.card(&[TAXI, COFFEE, STORE]).await;
    let before = world.purchases(card).await;
    let ids @ [taxi, coffee, store] = [before[0].id, before[1].id, before[2].id];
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
        assignee: Patch::Set(world.alice.member.into()),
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
    let new = world.land_beside(&rows, card).await;
    for (old, new) in ids.into_iter().zip(&new) {
        world.merge(old, new.id).await;
    }
    let after = world.purchases(card).await;
    assert_eq!(after.iter().map(|one| one.id).collect::<Vec<_>>(), ids);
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
async fn a_correction_merged_into_a_purchase_entered_by_hand_keeps_it_the_persons() {
    let world = world().await;
    let card = world.card(&[COFFEE]).await;
    let entered = world.enter(card, date(2026, 11, 30), -1200).await;
    world.note(entered, "by hand").await;
    world.import(&file(&[STORE]), &Target::Account(card)).await;
    let line = world.purchases(card).await[1].id;
    world.merge(entered, line).await;

    let tipped = STORE.replace("12.00", "14.40");
    let new = world.land_beside(&[&tipped], card).await;
    world.merge(entered, new[0].id).await;
    let after = &world.purchases(card).await[1];
    assert_eq!((after.id, after.amount_minor), (entered, -1440));
    assert!(after.entered_by_hand);
    assert_eq!(after.notes, Some(Notes::parse("by hand").unwrap()));
    assert_eq!(after.sources.len(), 2);
}

/// The names a receipt asks about, each with the purchases that wait and in how many places it can
/// be answered.
fn asked(receipt: &Receipt) -> Vec<(&str, u64, usize)> {
    let names = receipt.unknown_buyers.first.iter();
    let names = names.map(|one| (one.name.as_str(), one.purchases, one.candidates.len()));
    names.collect()
}

#[tokio::test]
async fn a_receipt_lists_the_names_nobody_knows() {
    let world = world().await;
    let ledger = world.server.ledger.clone();
    let other = "2026-11-20,2026-11-21,ELSEWHERE,,Bought,1.00";
    world
        .card(&[&format!("{other},ada  b"), &format!("{other},Dan")])
        .await;
    let rows = [
        "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,12.00,Ada B",
        "2026-11-28,2026-11-29,COFFEE,Cup,Bought,4.50,Ada B",
        "2026-11-27,2026-11-28,BOOKS,,Bought,8.00,1234",
        "2026-12-01,2026-12-02,ACME REFUND,,Returned,-3.25,",
    ];
    let text = file(&rows);
    let operation = StatementOperationId::new();
    let second = Target::New {
        name: "Second card".into(),
    };
    let done = world.try_import(operation, &text, &second).await.unwrap();
    // The household, this card and the other one; digits only for this card. Not Dan: he is in
    // the other file alone.
    assert_eq!(asked(&done.receipt), [("Ada B", 3, 3), ("1234", 1, 1)]);
    assert_eq!(done.receipt.unknown_buyers.more, 0);

    // Read again, it says what is true by then.
    let account = done.receipt.account;
    let scope = BuyerScope::Account(account);
    let digits = Buyer::parse("1234").unwrap();
    let alice = &world.alice;
    let is = Some(BuyerIs::Member(alice.member));
    let said = ledger.set_buyer(alice, scope, &digits, is, None).await;
    said.unwrap();
    let again = world.import(&text, &Target::Account(account)).await;
    assert!(again.known);
    assert_eq!(asked(&again.receipt), [("Ada B", 3, 3)]);

    // Undone, it asks only about a purchase that stayed since somebody had worked on it.
    let coffee = world.purchases(account).await[1].id;
    world.note(coffee, "with Dan").await;
    let undone = world.undo(done.receipt.id).await;
    assert_eq!(undone.kept, [coffee]);
    assert_eq!(asked(&undone), [("Ada B", 2, 3)]);
}

/// A receipt asks of a name only while its own purchases wait for an answer, whatever waits on
/// another card, and never where another card's digits can be answered.
#[tokio::test]
async fn a_receipt_asks_nothing_for_another_card() {
    let world = world().await;
    let rows = |date: &str| {
        let row = |shop: &str, buyer: &str| {
            format!("2026-11-{date},2026-11-{date},{shop},,Bought,8.00,{buyer}")
        };
        file(&[&*row("BOOKS", "1234"), &row("COFFEE", "Ada B")])
    };
    let mut receipts = Vec::new();
    for (name, date) in [("First card", "20"), ("Second card", "28")] {
        let (operation, into) = (
            StatementOperationId::new(),
            Target::New { name: name.into() },
        );
        let done = world.try_import(operation, &rows(date), &into).await;
        receipts.push(done.unwrap().receipt);
    }
    let [first, second] = [receipts[0].account, receipts[1].account];
    // The name in the household and on both cards, the digits on the second alone.
    assert_eq!(asked(&receipts[1]), [("Ada B", 2, 3), ("1234", 1, 1)]);

    let read_again = async |date: &str, account| {
        let into = Target::Account(account);
        world.import(&rows(date), &into).await.receipt
    };
    let alice = &world.alice;
    for (name, first_asks, second_asks) in [
        (
            "1234",
            vec![("Ada B", 2, 3), ("1234", 1, 1)],
            vec![("Ada B", 2, 3)],
        ),
        ("Ada B", vec![("1234", 1, 1), ("Ada B", 1, 2)], vec![]),
    ] {
        let (scope, buyer) = (BuyerScope::Account(second), Buyer::parse(name).unwrap());
        let is = Some(BuyerIs::Member(alice.member));
        let said = world
            .server
            .ledger
            .set_buyer(alice, scope, &buyer, is, None);
        said.await.unwrap();
        assert_eq!(asked(&read_again("20", first).await), first_asks, "{name}");
        assert_eq!(
            asked(&read_again("28", second).await),
            second_asks,
            "{name}"
        );
    }
}

fn buyer(one: &TransactionRecord) -> Option<&str> {
    one.buyer.as_ref().map(Buyer::as_str)
}

#[tokio::test]
async fn a_correction_merged_names_the_new_buyer() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let store = world.purchases(card).await[0].id;
    let other = STORE.replace("Ada", "Bea  B");
    let new = world.land_beside(&[&other], card).await;
    world.merge(store, new[0].id).await;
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
    world.merge(entered, line).await;
    let held = world.one(entered).await;
    assert_eq!(buyer(&held), Some("Ada"));

    let record = held.sources[0].id;
    let ledger = &world.server.ledger;
    let parted = ledger.unmerge(&world.alice, entered, record, None).await;
    let parted = world.one(parted.unwrap().id).await;
    assert_eq!(buyer(&parted), Some("Ada"));
    assert_eq!(buyer(&world.one(entered).await), None);
}

#[tokio::test]
async fn rules_fill_new_lines_only() {
    let world = world().await;
    let food = category(&world, "Food").await;
    let card = world.card(&[COFFEE, STORE]).await;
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

    // The store's own purchase, which was there, stays without a category.
    let rows = [
        &*COFFEE.replace("4.50", "5.40"),
        &STORE.replace("12.00", "14.40"),
    ];
    let new = world.land_beside(&rows, card).await;
    assert_eq!(new[0].splits, []);
    let categories: Vec<_> = new[1].splits.iter().map(|one| one.category).collect();
    assert_eq!(categories, [food]);
    assert_eq!(new[1].review, ReviewStatus::Unreviewed);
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
    assert_eq!(counts(&done), [2, 0, 0]);
    let unchanged = balances().await == before;
    assert!(unchanged, "an import changed a balance");
}

#[tokio::test]
async fn no_log_or_error_says_what_a_file_holds() {
    let world = world().await;
    // The amount is long, so that no id or time in the log holds its digits by chance.
    let secrets = [
        "QUOKKA",
        "Wombat",
        "Numbat",
        "7319462851",
        "73194628.51",
        "Bandicoot",
    ];
    let line = "2026-11-29,2026-11-30,QUOKKA,Wombat,Bought,73194628.51,Numbat";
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
            content: unread.as_bytes(),
            ..request
        })
        .await,
    ];
    assert!(matches!(
        errors,
        [ImportError::PlanChanged, ImportError::Refused(_)]
    ));
    said.extend(errors.iter().map(|one| format!("{one} {one:?}")));
    // Only this one names the account, for the person who may write in every one.
    let elsewhere = world.preview(&text, Some(&new_card())).await.unwrap();
    let elsewhere = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &elsewhere.plan,
        content: text.as_bytes(),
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
