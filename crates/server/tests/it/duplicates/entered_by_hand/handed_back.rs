//! A question between two purchases entered by hand, once no bank's record is left in either
//! (spec §8.4, M9): nobody answered it, so it stays, and a person can answer it.

use std::collections::BTreeSet;

use axum::http::StatusCode;
use coffer_domain::transactions::TransactionOrigin;
use serde_json::json;

use super::carried::{FINAL, HOLD, Lunch, ORDERS, pair};
use super::{enter, take_back};
use crate::duplicates::{
    account, dismiss, get, holding, link, merge, transactions, unmerge, world,
};

impl Lunch {
    async fn unbind(&self) {
        let syncs = self.world.server.app_state().sync;
        let (fed, account) = (self.link.provider_account.id, self.link.account.id);
        let unbound = syncs.unbind(&self.world.alice, fed, account).await;
        unbound.unwrap();
    }

    async fn bind(&self) {
        let syncs = self.world.server.app_state().sync;
        let (fed, account) = (self.link.provider_account.id, self.link.account.id);
        let bound = syncs.bind(&self.world.alice, fed, account).await;
        bound.unwrap();
    }

    /// Checks that the two entered hold no bank's record, and that whether they are one is asked.
    async fn asks_the_person(&self, case: &str) {
        for one in [self.held, self.tipped] {
            let one = get(&self.world, one).await;
            assert_eq!(one.origin, TransactionOrigin::Manual, "{case}");
        }
        assert!(self.asks().await.is_superset(&self.left()), "{case}: lost");
    }
}

/// Unbound and bound again, whichever of the bank's two was merged first.
#[tokio::test]
async fn unbinding_and_binding_again_keep_the_question() {
    for order in ORDERS {
        let case = format!("{order:?}");
        let lunch = Lunch::merged(order).await;

        lunch.unbind().await;
        lunch.asks_the_person(&case).await;
        lunch.bind().await;

        assert!(lunch.asks().await == lunch.left(), "{case}: bound again");
        lunch.list(&[HOLD, FINAL]).await;
        assert!(lunch.asks().await == lunch.left(), "{case}: a sync");
    }
}

/// Each of the bank's two taken out again by the person.
#[tokio::test]
async fn taking_out_the_last_record_keeps_the_question() {
    for order in ORDERS {
        let lunch = Lunch::merged(order).await;
        for id in order {
            let kept = holding(&lunch.world, &lunch.link, id).await;
            let mut records = kept.sources.iter();
            let its = records.find(|one| one.provider_txn_id == id).unwrap();
            let (status, _) = unmerge(&lunch.world, kept.id, its.id, None).await;
            assert_eq!(status, StatusCode::CREATED, "{order:?}");
        }
        lunch.asks_the_person(&format!("{order:?}")).await;
    }
}

/// While neither holds a record the person says that they are one, giving up the other on
/// purpose. The bank's two go to the one kept once the account is bound again.
#[tokio::test]
async fn two_handed_back_that_are_one_are_merged() {
    for tipped_stays in [true, false] {
        let case = format!("the one with its tip stays: {tipped_stays}");
        let lunch = Lunch::merged(["final", "hold"]).await;
        lunch.unbind().await;
        lunch.asks_the_person(&case).await;
        let (kept, gone) = if tipped_stays {
            (lunch.tipped, lunch.held)
        } else {
            (lunch.held, lunch.tipped)
        };

        let (status, body) = merge(&lunch.world, kept, json!({"duplicate": gone})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{case}: nothing was said");
        assert_eq!(body["code"], "merge_conflict", "{case}");
        let one = json!({"duplicate": gone, "discard_duplicate_state": true});
        let (status, _) = merge(&lunch.world, kept, one).await;

        assert_eq!(status, StatusCode::OK, "{case}");
        let all = transactions(&lunch.world, lunch.link.account.id).await;
        assert!(all.len() == 1 && all[0].id == kept, "{case}");
        assert_eq!(all[0].origin, TransactionOrigin::Manual, "{case}");
        assert!(all[0].flags.is_empty(), "{case}: still asked");
        lunch.bind().await;
        lunch.list(&[HOLD, FINAL]).await;
        let all = transactions(&lunch.world, lunch.link.account.id).await;
        assert!(all.len() == 1 && all[0].id == kept, "{case}: bound again");
        assert_eq!(all[0].sources.len(), 2, "{case}: bound again");
        assert!(all[0].flags.is_empty(), "{case}: asked again");
    }
}

/// While neither holds a record the person says that they are two: that outlives the binding.
#[tokio::test]
async fn two_handed_back_that_are_two_are_never_asked_about_again() {
    let lunch = Lunch::merged(["final", "hold"]).await;
    lunch.unbind().await;
    lunch.asks_the_person("unbound").await;
    let asking = get(&lunch.world, lunch.tipped).await;
    let lists = if asking.duplicate_candidates.is_empty() {
        lunch.held
    } else {
        lunch.tipped
    };

    let (status, _) = dismiss(&lunch.world, lists).await;

    assert_eq!(status, StatusCode::OK);
    assert!(lunch.asks().await.is_empty(), "still asked");
    lunch.bind().await;
    lunch.list(&[HOLD, FINAL]).await;
    assert!(lunch.asks().await.is_empty(), "asked once bound again");
    let other = ("other", -1_250, true);
    lunch.list(&[HOLD, FINAL, other]).await;
    lunch.is_tipped("other").await;
    assert!(lunch.asks().await.is_empty(), "asked after a merge");
}

/// The bank's hold of the 12.50 was merged into another entry and withdrawn, and that one into a
/// third: both sides of the question are the person's own, and hold nothing. What the bank reports
/// of the 12.50 next is asked about all the same.
#[tokio::test]
async fn a_question_between_two_without_records_hides_no_other() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let held = enter(&world, &checking, 2, -1_250).await;
    let between = enter(&world, &checking, 2, -1_300).await;
    let tipped = enter(&world, &checking, 2, -1_400).await;
    let link = link(&world, &checking).await;
    let lunch = Lunch {
        world,
        link,
        held,
        tipped,
    };
    lunch.list(&[HOLD]).await;
    let reported = json!({"duplicate": lunch.of("hold").await});
    let (status, _) = merge(&lunch.world, between, reported).await;
    assert_eq!(status, StatusCode::OK);
    take_back(&lunch.world, &lunch.link, "hold").await;
    let one = json!({"duplicate": between, "discard_duplicate_state": true});
    let (status, _) = merge(&lunch.world, tipped, one).await;
    assert_eq!(status, StatusCode::OK);
    lunch.asks_the_person("merged twice").await;

    lunch.list(&[("next", -1_250, false)]).await;

    let next = lunch.of("next").await;
    let both = BTreeSet::from([pair(held, tipped), pair(next, held)]);
    assert!(lunch.asks().await == both, "it counts unseen");
}

/// Takes the record `id` out of the purchase that holds it.
async fn take_out(lunch: &Lunch, id: &str, case: &str) {
    let kept = holding(&lunch.world, &lunch.link, id).await;
    let mut records = kept.sources.iter();
    let its = records.find(|one| one.provider_txn_id == id).unwrap();
    let (status, _) = unmerge(&lunch.world, kept.id, its.id, None).await;
    assert_eq!(status, StatusCode::CREATED, "{case}");
}

/// Merges the purchase of the record `id` and the lunch entered with its tip, asked either way.
async fn put_back(lunch: &Lunch, id: &str, from_the_banks: bool, case: &str) {
    let other = lunch.of(id).await;
    let (target, duplicate) = if from_the_banks {
        (other, lunch.tipped)
    } else {
        (lunch.tipped, other)
    };
    let (status, _) = merge(&lunch.world, target, json!({"duplicate": duplicate})).await;
    assert_eq!(status, StatusCode::OK, "{case}");
}

/// The person says that the two entered are two.
async fn are_two(lunch: &Lunch, case: &str) {
    let asking = get(&lunch.world, lunch.tipped).await;
    let lists = if asking.duplicate_candidates.contains(&lunch.held) {
        lunch.tipped
    } else {
        lunch.held
    };
    let (status, _) = dismiss(&lunch.world, lists).await;
    assert_eq!(status, StatusCode::OK, "{case}");
}

/// The ways the bank's two are taken out of the lunch that holds them.
const OUT: [&[&str]; 4] = [
    &["hold"],
    &["final"],
    &["hold", "final"],
    &["final", "hold"],
];

/// The answer is about the two the person entered, so no record that leaves and comes back, one
/// or both, in any order, asks it again.
#[tokio::test]
async fn an_answer_outlives_records_taken_out_and_merged_again() {
    for order in ORDERS {
        for out in OUT {
            for turned in [false, true] {
                let case = format!("{order:?}, out {out:?}, turned: {turned}");
                let lunch = Lunch::merged(order).await;
                are_two(&lunch, &case).await;

                for id in out {
                    take_out(&lunch, id, &case).await;
                }
                for id in out {
                    put_back(&lunch, id, turned, &case).await;
                }

                assert!(lunch.asks().await.is_empty(), "{case}: asked again");
                lunch.list(&[HOLD, FINAL]).await;
                assert!(lunch.asks().await.is_empty(), "{case}: a sync");
            }
        }
    }
}

/// Answered while neither holds a record, it stands once the bank's two are merged back.
#[tokio::test]
async fn an_answer_between_two_without_records_outlives_the_records_coming_back() {
    for order in ORDERS {
        let case = format!("{order:?}");
        let lunch = Lunch::merged(order).await;
        for id in order {
            take_out(&lunch, id, &case).await;
        }
        are_two(&lunch, &case).await;

        for id in order {
            put_back(&lunch, id, false, &case).await;
        }

        assert!(lunch.asks().await.is_empty(), "{case}: asked again");
    }
}

/// Two entries of 12.50 and one of 14.00 that held both of the bank's, taken out again. The hold
/// is asked about with one 12.50: once that one is merged into the 14.00, it is asked about with
/// the other, though no record is left on either side of the merge.
#[tokio::test]
async fn a_merge_of_two_without_records_looks_again_at_what_they_leave() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let held = enter(&world, &checking, 2, -1_250).await;
    let other = enter(&world, &checking, 2, -1_250).await;
    let tipped = enter(&world, &checking, 2, -1_400).await;
    let link = link(&world, &checking).await;
    let lunch = Lunch {
        world,
        link,
        held,
        tipped,
    };
    lunch.list(&[HOLD, FINAL]).await;
    lunch.is_tipped("final").await;
    lunch.is_tipped("hold").await;
    for id in ["hold", "final"] {
        take_out(&lunch, id, id).await;
    }
    let banks = lunch.of("hold").await;
    let asks = lunch.asks().await;
    let (first, second) = if asks.contains(&pair(banks, held)) {
        (held, other)
    } else {
        (other, held)
    };
    assert!(asks.contains(&pair(banks, first)), "the hold with one");
    assert!(!asks.contains(&pair(banks, second)), "not with both");

    let one = json!({"duplicate": first, "discard_duplicate_state": true});
    let (status, _) = merge(&lunch.world, tipped, one).await;

    assert_eq!(status, StatusCode::OK);
    let asks = lunch.asks().await;
    assert!(asks.contains(&pair(banks, second)), "it counts unseen");
}
