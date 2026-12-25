//! A question about a purchase entered by hand goes where a merge takes the bank's side of it
//! (spec §8.4, M9), another purchase entered by hand included: nobody said that these two aren't
//! one, so only an answer ends it.

use std::collections::BTreeSet;

use axum::http::StatusCode;
use coffer_domain::ids::TransactionId;
use serde_json::json;

use super::asked_again::asked;
use super::enter;
use crate::duplicates::{
    Link, World, account, apply, dismiss, get, holding, link, merge, record, transactions, unmerge,
    world,
};

/// A lunch entered as it was held, at 12.50, and again with its tip, at 14.00.
pub(super) struct Lunch {
    pub(super) world: World,
    pub(super) link: Link,
    pub(super) held: TransactionId,
    pub(super) tipped: TransactionId,
}

pub(super) const HOLD: (&str, i64, bool) = ("hold", -1_250, true);
pub(super) const FINAL: (&str, i64, bool) = ("final", -1_400, false);

/// Those in which the person may merge the bank's two.
pub(super) const ORDERS: [[&str; 2]; 2] = [["final", "hold"], ["hold", "final"]];

impl Lunch {
    /// The bank lists its hold and its final amount, and coffer asks about each with the one
    /// entered at that amount.
    async fn listed() -> Self {
        let world = world().await;
        let checking = account(&world, "Checking").await;
        let held = enter(&world, &checking, 2, -1_250).await;
        let tipped = enter(&world, &checking, 2, -1_400).await;
        let link = link(&world, &checking).await;
        let lunch = Self {
            world,
            link,
            held,
            tipped,
        };
        lunch.list(&[HOLD, FINAL]).await;
        let (first, last) = (lunch.of("hold").await, lunch.of("final").await);
        let each = BTreeSet::from([pair(first, held), pair(last, tipped)]);
        let asks = lunch.asks().await;
        assert!(asks.is_superset(&each), "each with the one of its amount");
        lunch
    }

    /// The bank's two are merged into the lunch with its tip, in `order`, and whether the two
    /// entered are one is what is asked.
    pub(super) async fn merged(order: [&str; 2]) -> Self {
        let lunch = Self::listed().await;
        for id in order {
            lunch.is_tipped(id).await;
        }
        assert!(lunch.asks().await == lunch.left(), "{order:?}: nobody asks");
        lunch
    }

    pub(super) async fn list(&self, records: &[(&str, i64, bool)]) {
        let records = records.iter();
        let records = records.map(|(id, amount, pending)| record(id, 2, *amount, "CAFE", *pending));
        apply(&self.world, &self.link, records.collect()).await;
    }

    pub(super) async fn of(&self, id: &str) -> TransactionId {
        holding(&self.world, &self.link, id).await.id
    }

    /// The person says that the record `id` is of the lunch they entered with its tip.
    pub(super) async fn is_tipped(&self, id: &str) {
        let other = self.of(id).await;
        let (status, _) = merge(&self.world, self.tipped, json!({"duplicate": other})).await;
        assert_eq!(status, StatusCode::OK);
    }

    pub(super) async fn asks(&self) -> BTreeSet<(TransactionId, TransactionId)> {
        let asked = asked(&self.world, &self.link).await.into_iter();
        asked.map(|(one, other)| pair(one, other)).collect()
    }

    /// The question about the two that were entered.
    pub(super) fn left(&self) -> BTreeSet<(TransactionId, TransactionId)> {
        BTreeSet::from([pair(self.held, self.tipped)])
    }
}

pub(super) fn pair(one: TransactionId, other: TransactionId) -> (TransactionId, TransactionId) {
    (one.min(other), one.max(other))
}

/// Whichever of the bank's two the person merges first.
#[tokio::test]
async fn a_merge_into_one_entered_keeps_the_question_about_another_entered() {
    for order in ORDERS {
        let lunch = Lunch::merged(order).await;
        let kept = get(&lunch.world, lunch.tipped).await;
        assert_eq!(kept.amount_minor, -1_400, "{order:?}");
        lunch.list(&[HOLD, FINAL]).await;
        assert!(lunch.asks().await == lunch.left(), "{order:?}: a sync");
    }
}

/// Told that the two are two, it asks no more, not even when more of the bank's joins one.
#[tokio::test]
async fn two_entered_that_were_told_apart_are_never_asked_about_again() {
    let lunch = Lunch::merged(ORDERS[0]).await;
    let asking = get(&lunch.world, lunch.tipped).await;
    let lists = if asking.duplicate_candidates.is_empty() {
        lunch.held
    } else {
        lunch.tipped
    };

    let (status, _) = dismiss(&lunch.world, lists).await;

    assert_eq!(status, StatusCode::OK);
    assert!(lunch.asks().await.is_empty(), "still asked");
    let again = ("again", -1_250, true);
    lunch.list(&[HOLD, FINAL, again]).await;
    let other = lunch.of("again").await;
    assert!(
        lunch.asks().await == BTreeSet::from([pair(other, lunch.held)]),
        "another of the bank's is a question of its own"
    );
    lunch.is_tipped("again").await;
    assert!(lunch.asks().await.is_empty(), "asked again");
}

/// Told that the two are one, the person keeps one.
#[tokio::test]
async fn two_entered_that_are_one_are_merged() {
    let lunch = Lunch::merged(ORDERS[0]).await;

    let one = json!({"duplicate": lunch.held, "discard_duplicate_state": true});
    let (status, _) = merge(&lunch.world, lunch.tipped, one).await;

    assert_eq!(status, StatusCode::OK);
    let all = transactions(&lunch.world, lunch.link.account.id).await;
    let amounts: Vec<i64> = all.iter().map(|one| one.amount_minor).collect();
    assert_eq!(amounts, [-1_400]);
    assert!(all[0].flags.is_empty(), "still asked");
}

/// While the question about the two entered is open, what else the bank reports of the amount is
/// asked about too, or it would count unseen beside the one entered.
#[tokio::test]
async fn an_open_question_between_two_entered_hides_no_other() {
    let lunch = Lunch::merged(ORDERS[0]).await;

    lunch.list(&[HOLD, FINAL, ("other", -1_250, false)]).await;

    let other = lunch.of("other").await;
    let mut both = lunch.left();
    both.insert(pair(other, lunch.held));
    assert!(lunch.asks().await == both, "not both questions");
}

/// The hold taken out again is what it was asked about with before, at once.
#[tokio::test]
async fn a_record_taken_out_is_asked_about_with_the_one_entered_again() {
    let lunch = Lunch::merged(ORDERS[0]).await;

    let kept = holding(&lunch.world, &lunch.link, "hold").await;
    let mut records = kept.sources.iter();
    let hold = records.find(|one| one.provider_txn_id == "hold").unwrap();
    let (status, _) = unmerge(&lunch.world, kept.id, hold.id, None).await;
    assert_eq!(status, StatusCode::CREATED);

    let hold = lunch.of("hold").await;
    let asks = lunch.asks().await;
    assert!(asks.contains(&pair(hold, lunch.held)), "nobody asks");
}
