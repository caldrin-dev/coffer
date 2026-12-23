//! What a person entered by hand before their bank was linked, and the bank then reports: it is
//! asked about, never counted twice in silence (spec §8.4, M9).

use std::collections::BTreeSet;

use super::{World, reported, txn, world};
use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::transactions::{TransactionFlag, TransactionOrigin};
use coffer_server::ledger::transactions::NewManualTransactionInput;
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
