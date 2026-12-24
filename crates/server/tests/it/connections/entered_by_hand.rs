//! What a person entered by hand before their bank was linked, and the bank then reports: it is
//! asked about, never counted twice in silence (spec §8.4, M9).

use std::collections::BTreeSet;

use super::{World, reported, txn, world};
use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::transactions::{TransactionFlag, TransactionOrigin};
use coffer_server::ledger::transactions::NewManualTransactionInput;
use coffer_server::sync::provider::ProviderAccountData;
use coffer_store::TransactionRecord;
use jiff::civil::date;
use serde_json::{Value, json};

fn flagged(one: &TransactionRecord) -> bool {
    one.flags.contains(&TransactionFlag::PossibleDuplicate)
}

impl World {
    /// Binds the provider account `acct-1` to `account` through the API.
    async fn bind_answer(&self, account: AccountId) -> (StatusCode, Value) {
        let provider_account = self.provider_account("acct-1").await;
        let writer = self.token(Scope::Write).await;
        let uri = format!("/api/v1/provider-accounts/{}/bind", provider_account.id);
        let body = json!({"account": account.to_string()});
        self.call(Method::POST, &uri, &writer, Some(body)).await
    }

    /// Enters what `txn` reports, in words of the person's own.
    async fn enter(&self, account: AccountId, minor_units: i64) -> TransactionId {
        let input = NewManualTransactionInput {
            account,
            posted_on: date(2027, 1, 10),
            minor_units,
            description: "Coffee with Sam".into(),
            payee: None,
            memo: None,
            notes: Some("from the shared pot".into()),
        };
        let ledger = &self.server.ledger;
        let entered = ledger.create_manual_transaction(&self.alice, input, None);
        entered.await.unwrap().id
    }

    async fn hold(&self, purchases: &[(&str, &str)]) {
        let purchases = purchases.iter().map(|(id, amount)| txn(id, amount));
        self.sync_once(vec![reported("acct-1", "USD", None, purchases.collect())])
            .await;
    }
}

/// A purchase entered by hand before the bank feed was bound comes in from the feed too: it
/// is counted once, or someone is asked.
#[tokio::test]
async fn a_bind_never_silently_doubles_a_purchase_entered_by_hand() {
    let world = world().await;
    let checking = world.account("Checking", "USD").await;
    world.enter(checking, -12_500).await;
    world.hold(&[("t-1", "-125.00")]).await;

    let (status, _) = world.bind_answer(checking).await;

    let all = world.transactions(checking).await;
    assert!(
        status != StatusCode::OK || all.len() == 1 || all.iter().any(flagged),
        "the purchase is there twice and nothing says so"
    );
}

#[tokio::test]
async fn three_alike_are_three_questions_and_the_bind_counts_them() {
    let world = world().await;
    let checking = world.account("Checking", "USD").await;
    let mut entered = BTreeSet::new();
    for _ in 0..3 {
        entered.insert(world.enter(checking, -400).await);
    }
    let alike = [("a", "-4.00"), ("b", "-4.00"), ("c", "-4.00")];
    world.hold(&alike).await;

    let (status, bound) = world.bind_answer(checking).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(bound["possible_duplicates"], 3, "the answer counts them");
    let all = world.transactions(checking).await;
    let lists = all.iter().map(|one| one.duplicate_candidates.len());
    assert_eq!(lists.sum::<usize>(), 3, "one question each");
    let asked: BTreeSet<_> = all
        .iter()
        .flat_map(|one| &one.duplicate_candidates)
        .collect();
    assert!(asked == entered.iter().collect(), "each about another one");
}

/// A coffee entered by hand and the same one reported, which a person said are two purchases.
/// The later of the two asked: the reported one when the other was `entered_first`. Returns the
/// account, the one entered and the one reported.
async fn two_coffees(world: &World, entered_first: bool) -> [TransactionId; 2] {
    let checking = world.account("Checking", "USD").await;
    let entered = if entered_first {
        let entered = world.enter(checking, -400).await;
        world.hold(&[("a", "-4.00")]).await;
        world.bind_answer(checking).await;
        entered
    } else {
        world.hold(&[("a", "-4.00")]).await;
        world.bind_answer(checking).await;
        // An account a bank feeds takes nothing entered by hand.
        let fed = world.provider_account("acct-1").await.id;
        let mut tx = world.server.store.begin().await.unwrap();
        tx.end_binding(fed).await.unwrap();
        tx.commit().await.unwrap();
        let entered = world.enter(checking, -400).await;
        let mut tx = world.server.store.begin().await.unwrap();
        tx.bind_provider_account(fed, checking).await.unwrap();
        tx.commit().await.unwrap();
        entered
    };
    let all = world.transactions(checking).await;
    let reported = all.iter().find(|one| one.id != entered).unwrap().id;
    let (asking, other) = if entered_first {
        (reported, entered)
    } else {
        (entered, reported)
    };
    let ledger = &world.server.ledger;
    ledger
        .dismiss_duplicate(&world.alice, asking, &[other])
        .await
        .unwrap();
    let all = world.transactions(checking).await;
    assert!(!all.iter().any(flagged), "answered");
    [entered, reported]
}

/// That they are two purchases is still known while the bank's record is held, and once it is
/// back, whichever of the two asked.
#[tokio::test]
async fn an_answer_about_one_entered_by_hand_outlives_an_unbind_and_a_bind() {
    for entered_first in [true, false] {
        let case = format!("entered first: {entered_first}");
        let world = world().await;
        let [entered, reported] = two_coffees(&world, entered_first).await;
        let store = &world.server.store;
        let checking = store.get_transaction(entered).await.unwrap().account;
        let fed = world.provider_account("acct-1").await.id;

        let unbound = world.server.sync.unbind(&world.alice, fed, checking).await;
        assert_eq!(unbound.unwrap().transactions_kept, 1, "{case}");
        let all = world.transactions(checking).await;
        assert_eq!(all.len(), 2, "unbound, {case}");
        assert!(!all.iter().any(flagged), "asked by the unbind, {case}");
        let ledger = &world.server.ledger;
        let again = ledger
            .dismiss_duplicate(&world.alice, entered, &[reported])
            .await;
        assert!(again.is_ok(), "the same answer is refused, {case}");

        let (_, bound) = world.bind_answer(checking).await;
        assert_eq!(bound["rejoined"], 1, "{case}");
        assert_eq!(bound["possible_duplicates"], 0, "{case}");
        world.hold(&[("a", "-4.00")]).await;
        let all = world.transactions(checking).await;
        assert_eq!(all.len(), 2, "bound again, {case}");
        assert!(!all.iter().any(flagged), "asked once bound again, {case}");
        let mut tx = store.begin_read().await.unwrap();
        let apart = tx.kept_apart_from(entered).await.unwrap();
        assert!(apart == [reported], "the answer is lost, {case}");
    }
}

/// The answer was about the bank's record: once the bank takes that back, what stays for its
/// note may be the purchase that was entered. Nor does it wait for a record taken back while held.
#[tokio::test]
async fn an_answer_about_one_entered_by_hand_ends_with_the_record() {
    for (entered_first, held) in [(true, false), (false, false), (true, true), (false, true)] {
        let case = format!("entered first: {entered_first}, held: {held}");
        let world = world().await;
        let [entered, imported] = two_coffees(&world, entered_first).await;
        let store = &world.server.store;
        let checking = store.get_transaction(entered).await.unwrap().account;
        let noted = "UPDATE transactions SET notes = 'mine' WHERE id = ?";
        store
            .execute_unchecked_for_tests(noted, &imported.to_string())
            .await
            .unwrap();
        if held {
            let fed = world.provider_account("acct-1").await.id;
            let unbound = world.server.sync.unbind(&world.alice, fed, checking).await;
            assert_eq!(unbound.unwrap().transactions_kept, 1, "{case}");
        }
        let withdrawn = ProviderAccountData {
            removed: vec!["a".into()],
            ..reported("acct-1", "USD", None, Vec::new())
        };

        world.sync_once(vec![withdrawn]).await;

        let all = world.transactions(checking).await;
        assert_eq!(all.len(), 2, "{case}");
        let asked = all.iter().filter(|one| flagged(one)).count();
        assert_eq!(asked, 1, "{case}");
    }
}

/// The bank changes its account's currency, so the hold told apart stays held while the account
/// feeds another one. Removing the connection ends the hold and the answer: the two are asked
/// about in the account they are in.
#[tokio::test]
async fn an_answer_in_the_account_a_bound_one_left_ends_with_its_removed_hold() {
    let world = world().await;
    let checking = world.account("Checking", "USD").await;
    let euros = world.account("Euro account", "EUR").await;
    let entered = world.enter(checking, -400).await;
    let mut coffee = txn("a", "-4.00");
    coffee.pending = true;
    world
        .sync_once(vec![reported("acct-1", "USD", None, vec![coffee])])
        .await;
    world.bind_answer(checking).await;
    let all = world.transactions(checking).await;
    let imported = all.iter().find(|one| one.id != entered).unwrap().id;
    let ledger = &world.server.ledger;
    let answered = ledger
        .dismiss_duplicate(&world.alice, imported, &[entered])
        .await;
    answered.unwrap();
    let fed = world.provider_account("acct-1").await.id;
    let sync = &world.server.sync;
    sync.unbind(&world.alice, fed, checking).await.unwrap();
    world
        .sync_once(vec![reported("acct-1", "EUR", None, Vec::new())])
        .await;
    let (_, bound) = world.bind_answer(euros).await;
    assert_eq!(bound["records_other_currency"], 1, "the hold isn't held");
    let all = world.transactions(checking).await;
    assert!(!all.iter().any(flagged), "while it waits");

    let removed = sync.remove_connection(&world.alice, world.connection);
    removed.await.unwrap();

    let all = world.transactions(checking).await;
    assert_eq!(all.len(), 2, "one is lost");
    let asked = all.iter().filter(|one| flagged(one)).count();
    assert_eq!(asked, 1, "nobody is asked");
}

/// Undoing a link gives back what the person entered, and linking again finds it.
#[tokio::test]
async fn an_unbound_record_leaves_the_purchase_to_the_person_and_comes_back_to_it() {
    let world = world().await;
    let checking = world.account("Checking", "USD").await;
    let entered = world.enter(checking, -400).await;
    world.hold(&[("a", "-4.00")]).await;
    world.bind_answer(checking).await;
    let all = world.transactions(checking).await;
    let imported = all.iter().find(|one| one.id != entered).unwrap().id;
    let ledger = &world.server.ledger;
    let merged = ledger.merge(&world.alice, entered, imported, false).await;
    assert_eq!(merged.unwrap().description, all[0].raw_description.as_str());

    let fed = world.provider_account("acct-1").await.id;
    let unbound = world.server.sync.unbind(&world.alice, fed, checking).await;
    assert_eq!(unbound.unwrap().transactions_kept, 1);
    let all = world.transactions(checking).await;
    assert_eq!(all.len(), 1, "unbound");
    assert_eq!(all[0].origin, TransactionOrigin::Manual, "unbound");
    assert!(all[0].id == entered && all[0].flags.is_empty(), "unbound");
    assert_eq!(all[0].raw_description.as_str(), "Coffee with Sam");

    let (_, bound) = world.bind_answer(checking).await;
    assert_eq!(bound["rejoined"], 1);
    let all = world.transactions(checking).await;
    assert_eq!(all.len(), 1, "bound again");
    assert_eq!(all[0].origin, TransactionOrigin::Imported, "bound again");
    assert_eq!(all[0].sources.len(), 1, "bound again");
    assert_ne!(all[0].raw_description.as_str(), "Coffee with Sam");
    let notes = all[0]
        .notes
        .as_ref()
        .map(coffer_domain::transactions::Notes::as_str);
    assert_eq!(notes, Some("from the shared pot"));
}
