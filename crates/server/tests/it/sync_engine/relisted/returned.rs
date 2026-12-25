//! A bank that goes back to an id it had given up: a question ends by itself only when one
//! answer lists both sides, and while it is open the two can be merged.

use super::super::txn;
use super::{Bank, worded};
use coffer_server::ledger::LedgerError;
use coffer_server::sync::provider::{ProviderKind, ProviderTransaction};
use jiff::civil::Date;

/// What the bank lists every day, if it lists anything else.
fn others(day: Date, any: bool) -> Vec<ProviderTransaction> {
    any.then(|| worded("x", day, "-7.00", "GROCER"))
        .into_iter()
        .collect()
}

/// A question about `p-1` and `p-2`, after which the bank listed `p-1` alone again.
async fn gone_back(beside_others: bool) -> (Bank, Date) {
    let bank = Bank::new().await;
    let day = bank.world.days_ago(5);
    for id in ["p-1", "p-2", "p-1"] {
        let mut listed = others(day, beside_others);
        listed.push(txn(id, day, "-42.10"));
        bank.lists(&listed).await;
    }
    (bank, day)
}

#[tokio::test]
async fn going_back_to_the_old_id_leaves_the_question_open() {
    for (case, any) in [("beside another purchase", true), ("alone", false)] {
        let (bank, day) = gone_back(any).await;
        let count = 2 + usize::from(any);
        assert_eq!(bank.counts().await, (count, 1), "{case}");
        for id in ["p-2", "p-1", "p-1", "p-2"] {
            let mut listed = others(day, any);
            listed.push(txn(id, day, "-42.10"));
            bank.lists(&listed).await;
            assert_eq!(bank.counts().await, (count, 1), "{case}, back and forth");
        }
    }
}

/// Another bank's purchase, like neither, is merged into one of the two and taken out again. The
/// times the two were listed overlap, which alone answers nothing.
#[tokio::test]
async fn what_passes_through_one_of_the_two_leaves_the_question_open() {
    for id in ["p-1", "p-2"] {
        let (mut bank, day) = gone_back(false).await;
        bank.also_fed_by(ProviderKind::SimpleFin, "acct-2").await;
        let other = worded("o", day, "-7.00", "GROCER");
        bank.lists_as("acct-2", 88, &[other]).await;
        assert_eq!(bank.counts().await, (3, 1), "{id}: before");
        let (kept, gone) = (bank.holding(id).await.id, bank.holding("o").await.id);
        bank.merge(kept, gone).await.unwrap();
        assert_eq!(bank.counts().await, (2, 1), "{id}: merged");
        bank.unmerge("o").await;
        assert_eq!(bank.counts().await, (3, 1), "{id}: taken out");
        let flagged = |one: &coffer_store::TransactionRecord| {
            !one.flags.is_empty() || !one.duplicate_candidates.is_empty()
        };
        assert!(
            !flagged(&bank.holding("o").await),
            "{id}: it is the other's"
        );
    }
}

#[tokio::test]
async fn while_the_question_is_open_the_two_can_be_merged() {
    for (case, any) in [("beside another purchase", true), ("alone", false)] {
        for turned in [false, true] {
            let (bank, day) = gone_back(any).await;
            let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
            let (kept, gone) = if turned { (other, one) } else { (one, other) };
            assert!(bank.merge(kept, gone).await.is_ok(), "{case}");
            for id in ["p-1", "p-2"] {
                let mut listed = others(day, any);
                listed.push(txn(id, day, "-42.10"));
                bank.lists(&listed).await;
                assert_eq!(bank.counts().await, (1 + usize::from(any), 0), "{case}");
            }
        }
    }
}

#[tokio::test]
async fn one_answer_with_both_ends_the_question_after_going_back() {
    let (bank, day) = gone_back(true).await;
    let mut both = others(day, true);
    both.extend([txn("p-1", day, "-42.10"), txn("p-2", day, "-42.10")]);
    bank.lists(&both).await;
    assert_eq!(bank.counts().await, (3, 0));
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    assert!(
        matches!(bank.merge(one, other).await, Err(LedgerError::Invalid(_))),
        "the bank listed two"
    );
}

/// An un-merge made by mistake can be taken back.
#[tokio::test]
async fn two_a_person_parted_can_be_merged_again() {
    let (bank, _) = gone_back(true).await;
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    bank.merge(one, other).await.unwrap();
    bank.unmerge("p-2").await;
    assert_eq!(bank.counts().await, (3, 0));
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    assert!(bank.merge(one, other).await.is_ok());
}

#[tokio::test]
async fn another_providers_record_leaves_the_question_open_after_going_back() {
    let (mut bank, day) = gone_back(true).await;
    bank.also_fed_by(ProviderKind::SimpleFin, "acct-2").await;
    bank.lists_as("acct-2", 88, &[txn("q-1", day, "-42.10")])
        .await;
    assert_eq!(bank.counts().await, (3, 1), "it joins one of the two");
}

/// Nobody was asked while the account was unbound, and no answer listed the two together.
#[tokio::test]
async fn going_back_while_unbound_is_asked_about_by_the_bind() {
    let bank = Bank::unbound().await;
    let day = bank.world.days_ago(5);
    for id in ["p-1", "p-2", "p-1"] {
        bank.lists(&[worded("x", day, "-7.00", "GROCER"), txn(id, day, "-42.10")])
            .await;
    }
    bank.bind().await;
    assert_eq!(bank.counts().await, (3, 1));
    let (one, other) = (bank.holding("p-1").await.id, bank.holding("p-2").await.id);
    assert!(bank.merge(one, other).await.is_ok());
}
