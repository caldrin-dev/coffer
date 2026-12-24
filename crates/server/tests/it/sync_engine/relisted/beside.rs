//! A purchase listed again under a new id beside the other questions and answers of spec §8.4,
//! and beside what a person did with the first one.

use super::super::txn;
use super::{Bank, history, worded};
use coffer_domain::ids::CategoryId;
use coffer_domain::transactions::{CategoryKind, SplitInput};
use coffer_server::ledger::categories::{CategoryGroupInput, CategoryInput};
use coffer_server::ledger::transactions::{NewManualTransactionInput, TransactionPatch};
use coffer_server::sync::provider::{ProviderKind, ProviderTransaction};
use coffer_store::TransactionRecord;

fn pending(one: ProviderTransaction) -> ProviderTransaction {
    ProviderTransaction {
        pending: true,
        ..one
    }
}

async fn category(bank: &Bank) -> CategoryId {
    let ledger = bank.world.server.app_state().ledger;
    let input = CategoryGroupInput {
        name: "Home".into(),
        position: None,
    };
    let group = ledger.create_category_group(&bank.world.alice, input, None);
    let input = CategoryInput {
        group: group.await.unwrap().id,
        name: "Groceries".into(),
        kind: CategoryKind::Expense,
        position: None,
    };
    let category = ledger.create_category(&bank.world.alice, input, None);
    category.await.unwrap().id
}

/// What a person can do with a purchase that is more than a note. One can't have both.
#[derive(Debug, Clone, Copy)]
enum Work {
    Split,
    Linked,
}

impl Work {
    fn is_on(self, one: &TransactionRecord) -> bool {
        match self {
            Self::Split => one.splits.len() == 2,
            Self::Linked => one.transfer_link.is_some(),
        }
    }
}

/// Splits the transaction holding `id`, of `value`, in two, or links it with a deposit elsewhere.
async fn work_on(bank: &Bank, work: Work, id: &str, value: i64) {
    let ledger = bank.world.server.app_state().ledger;
    let alice = &bank.world.alice;
    let held = bank.holding(id).await;
    if matches!(work, Work::Split) {
        let category = category(bank).await;
        let split = |minor_units| SplitInput {
            category,
            minor_units,
            goal: None,
        };
        let patch = TransactionPatch {
            splits: Some(vec![split(-1_000), split(value + 1_000)]),
            ..TransactionPatch::default()
        };
        let split = ledger.update_transaction(alice, held.id, patch).await;
        split.unwrap();
        return;
    }
    let savings = bank.world.account("Savings", "USD").await;
    let deposit = NewManualTransactionInput {
        account: savings,
        posted_on: held.posted_on,
        minor_units: -value,
        description: "Moved".into(),
        payee: None,
        memo: None,
        notes: None,
    };
    let deposit = ledger.create_manual_transaction(alice, deposit, None).await;
    let deposit = deposit.unwrap().id;
    ledger
        .create_transfer_link(alice, held.id, deposit, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn splits_or_a_transfer_link_stay_with_the_one_they_were_made_on() {
    for work in [Work::Split, Work::Linked] {
        let bank = Bank::new().await;
        let day = bank.world.days_ago(5);
        bank.lists(&[txn("p-1", day, "-42.10")]).await;
        work_on(&bank, work, "p-1", -4_210).await;
        bank.lists(&[txn("p-2", day, "-42.10")]).await;
        assert_eq!(bank.counts().await, (2, 1), "{work:?}");
        let (first, second) = (bank.holding("p-1").await, bank.holding("p-2").await);
        assert!(work.is_on(&first) && !work.is_on(&second), "{work:?}");
        // The bank goes back and forth meanwhile.
        bank.lists(&[txn("p-1", day, "-42.10")]).await;
        bank.merge(first.id, second.id).await.unwrap();
        bank.lists(&[txn("p-2", day, "-42.10")]).await;
        assert!(work.is_on(&bank.holding("p-2").await), "{work:?}, merged");
    }
}

#[tokio::test]
async fn splits_or_a_transfer_link_stay_through_a_renaming_and_its_undoing() {
    for work in [Work::Split, Work::Linked] {
        let bank = Bank::new().await;
        let (old, mut new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
        bank.lists(&old).await;
        work_on(&bank, work, "old-7", -1_750).await;
        let worked_on = bank.holding("old-7").await.id;
        bank.lists(&new).await;
        let joined = bank.holding("new-7").await;
        assert!(joined.id == worked_on && work.is_on(&joined), "{work:?}");
        new.push(old[7].clone());
        bank.lists(&new).await;
        let (first, second) = (bank.holding("old-7").await, bank.holding("new-7").await);
        assert!(first.id == worked_on && work.is_on(&first), "{work:?}");
        assert!(!work.is_on(&second), "{work:?}, parted");
    }
}

/// Two holds alike, one of them posted: the other hold isn't what the new id is.
#[tokio::test]
async fn beside_a_hold_just_like_it_the_posted_one_is_asked_about() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(2);
    let hold = |id: &str| pending(txn(id, day, "-3.00"));
    bank.lists(&[hold("h-1"), hold("h-2")]).await;
    bank.lists(&[txn("p-1", day, "-3.00"), hold("h-2")]).await;
    let before = bank.counts().await;
    assert_eq!(before.0, 2);
    bank.lists(&[txn("p-2", day, "-3.00"), hold("h-2")]).await;
    assert_eq!(bank.all().await.len(), 3, "nothing is joined");
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    let asked = (one.max(other), one.min(other));
    assert!(bank.questions().await.contains(&asked));
    // The bank goes back, then the hold posts too.
    bank.lists(&[txn("p-1", day, "-3.00"), hold("h-2")]).await;
    assert!(bank.questions().await.contains(&asked), "still open");
    bank.merge(one, other).await.unwrap();
    bank.lists(&[txn("p-1", day, "-3.00"), txn("p-3", day, "-3.00")])
        .await;
    assert_eq!(bank.all().await.len(), 2, "two coffees");
}

/// Another provider reports the same purchase once: it stays with the first one.
#[tokio::test]
async fn a_second_provider_reports_one_of_the_two() {
    let mut bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    let first = bank.world.connection;
    let second = bank.also_fed_by(ProviderKind::SimpleFin, "acct-2").await;
    bank.lists_as("acct-2", 88, &[txn("q-1", day, "-42.10")])
        .await;
    assert_eq!(bank.counts().await, (1, 0), "one purchase");
    for id in ["p-2", "p-1", "p-2"] {
        bank.world.connection = first;
        bank.lists(&[txn(id, day, "-42.10")]).await;
        bank.world.connection = second;
        bank.lists_as("acct-2", 88, &[txn("q-1", day, "-42.10")])
            .await;
        assert_eq!(bank.counts().await, (2, 1), "one question");
    }
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    bank.merge(one, other).await.unwrap();
    assert_eq!(bank.holding("q-1").await.id, one);
    assert_eq!(bank.counts().await, (1, 0));
}

#[tokio::test]
async fn two_a_person_parted_are_not_asked_about_again() {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    bank.lists(&[txn("p-2", day, "-42.10")]).await;
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    bank.merge(one, other).await.unwrap();
    bank.unmerge("p-2").await;
    for id in ["p-2", "p-1", "p-2"] {
        bank.lists(&[txn(id, day, "-42.10")]).await;
        assert_eq!(bank.counts().await, (2, 0), "answered");
    }
}

/// One entered by hand is asked about with one of the two, and each question ends by itself
/// or by a person.
#[tokio::test]
async fn beside_one_entered_by_hand_each_is_in_its_own_question() {
    let bank = Bank::unbound().await;
    let day = bank.world.days_ago(5);
    let entered = NewManualTransactionInput {
        account: bank.account,
        posted_on: day,
        minor_units: -4_210,
        description: "Dinner".into(),
        payee: None,
        memo: None,
        notes: None,
    };
    let ledger = bank.world.server.app_state().ledger;
    let entered = ledger.create_manual_transaction(&bank.world.alice, entered, None);
    let entered = entered.await.unwrap().id;
    bank.world.bound("acct-1", "USD", bank.account).await;
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (2, 1), "is it the one entered?");
    for id in ["p-2", "p-1", "p-2"] {
        bank.lists(&[txn(id, day, "-42.10")]).await;
        assert_eq!(bank.counts().await, (3, 2), "and is it the first one?");
    }
    let first = bank.holding("p-1").await.id;
    bank.merge(entered, first).await.unwrap();
    assert_eq!(bank.counts().await, (2, 1), "the second question is left");
    let second = bank.holding("p-2").await.id;
    bank.merge(entered, second).await.unwrap();
    bank.lists(&[txn("p-1", day, "-42.10")]).await;
    assert_eq!(bank.counts().await, (1, 0));
}

/// A renamed one another provider reports too stays one purchase with it.
#[tokio::test]
async fn renamed_ones_stay_with_what_another_provider_reports() {
    let mut bank = Bank::new().await;
    let (old, new) = (history(&bank, 8, "old"), history(&bank, 8, "new"));
    bank.lists(&old).await;
    let first = bank.world.connection;
    bank.also_fed_by(ProviderKind::SimpleFin, "acct-2").await;
    let others: Vec<_> = old
        .iter()
        .map(|one| {
            let id = format!("their-{}", one.provider_id);
            worded(
                &id,
                one.posted_on.unwrap(),
                &one.amount_raw,
                &one.description,
            )
        })
        .collect();
    bank.lists_as("acct-2", 88, &others).await;
    assert_eq!(bank.counts().await, (8, 0));
    bank.world.connection = first;
    bank.lists(&new).await;
    assert_eq!(bank.counts().await, (8, 0));
    assert_eq!(bank.holding("new-3").await.sources.len(), 3);
}
