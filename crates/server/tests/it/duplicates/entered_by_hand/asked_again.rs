//! Which purchase one entered by hand is asked about with, and what is asked next (spec §8.4,
//! M9): the nearest first, and each other one near enough once the nearest is told apart or
//! gone, never the same pair twice.

use std::collections::BTreeSet;

use axum::http::StatusCode;
use coffer_domain::ids::TransactionId;
use serde_json::json;

use super::{enter, questions, take_back};
use crate::duplicates::{
    Link, World, account, apply, dismiss, get, holding, link, merge, record, transactions, unmerge,
    world,
};

/// The pairs asked about in the account of `link`, each as it is listed.
pub(super) async fn asked(world: &World, link: &Link) -> BTreeSet<(TransactionId, TransactionId)> {
    let all = transactions(world, link.account.id).await;
    let pairs = all.iter().flat_map(|one| {
        let others = one.duplicate_candidates.iter();
        others.map(|other| (one.id, *other))
    });
    pairs.collect()
}

/// Both stood before the upgrade, a day apart, and the first sync after it brings another
/// purchase of the amount, four days from the one entered.
#[tokio::test]
async fn the_first_sync_after_the_upgrade_asks_about_the_nearest_first() {
    let (world, link, entered, near) = super::lunch(false).await;
    let store = &world.server.store;
    for (sql, id) in [
        (
            "DELETE FROM duplicate_candidates WHERE transaction_id = ?",
            near.to_string(),
        ),
        (
            "UPDATE transactions SET flag_possible_duplicate = 0 WHERE id = ?",
            near.to_string(),
        ),
        (
            "INSERT INTO entered_by_hand_unasked (account_id) VALUES (?)",
            link.account.id.to_string(),
        ),
    ] {
        store.execute_unchecked_for_tests(sql, &id).await.unwrap();
    }

    let new = record("b", 6, -1_250, "CAFE 0042", false);
    apply(&world, &link, vec![new]).await;

    let far = holding(&world, &link, "b").await.id;
    assert!(
        asked(&world, &link).await == BTreeSet::from([(near, entered)]),
        "not asked about with the nearest"
    );
    dismiss(&world, near).await;
    assert!(
        asked(&world, &link).await == BTreeSet::from([(far, entered)]),
        "the next one isn't asked about"
    );
}

/// Said not to be the nearest, it is asked about with the next at once, whichever of the two
/// lists the other, and the answer shows it when it is about the one dismissed.
#[tokio::test]
async fn a_dismissal_asks_about_the_next_nearest() {
    let (world, link, entered, near) = super::lunch(false).await;
    let new = record("b", 5, -1_250, "BISTRO", false);
    apply(&world, &link, vec![new]).await;
    let far = holding(&world, &link, "b").await.id;
    assert_eq!(questions(&world, &link, far).await, 0, "one at a time");

    let (status, answer) = dismiss(&world, near).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["flags"], json!([]), "the one dismissed is in none");
    assert_eq!(get(&world, far).await.duplicate_candidates, [entered]);
    dismiss(&world, far).await;
    assert!(asked(&world, &link).await.is_empty(), "both are answered");
    apply(&world, &link, Vec::new()).await;
    assert!(asked(&world, &link).await.is_empty(), "asked again");
}

/// One entered after what the bank reported lists it: dismissing it answers with its next
/// question.
#[tokio::test]
async fn the_answer_to_a_dismissal_shows_the_next_question() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let link = link(&world, &checking).await;
    let reported = |id, day| record(id, day, -1_250, "CAFE", false);
    apply(&world, &link, vec![reported("a", 3), reported("b", 5)]).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(link.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();
    let entered = enter(&world, &checking, 2, -1_250).await;
    let near = holding(&world, &link, "a").await.id;
    assert_eq!(get(&world, entered).await.duplicate_candidates, [near]);

    let (status, answer) = dismiss(&world, entered).await;

    assert_eq!(status, StatusCode::OK);
    let far = holding(&world, &link, "b").await.id;
    assert_eq!(answer["flags"], json!(["possible_duplicate"]));
    assert_eq!(answer["duplicate_candidates"], json!([far]));
}

/// Three entered and three reported, all alike: every pair can be asked about, none twice.
#[tokio::test]
async fn three_alike_are_never_asked_about_the_same_pair_twice() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    for _ in 0..3 {
        enter(&world, &checking, 2, -400).await;
    }
    let link = link(&world, &checking).await;
    let coffee = |id| record(id, 2, -400, "CAFE", false);
    apply(&world, &link, vec![coffee("a"), coffee("b"), coffee("c")]).await;

    let mut answered = BTreeSet::new();
    while let Some((lists, listed)) = asked(&world, &link).await.pop_first() {
        assert!(answered.insert((lists, listed)), "a pair is asked twice");
        dismiss(&world, lists).await;
    }

    assert_eq!(answered.len(), 9, "each could be any other");
}

/// The one a question was about is gone, deleted by the person or withdrawn by the bank: the
/// one left is asked about with the next.
#[tokio::test]
async fn one_whose_question_went_with_the_other_is_asked_about_with_the_next() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let far = enter(&world, &checking, 5, -1_250).await;
    let near = enter(&world, &checking, 2, -1_250).await;
    let link = link(&world, &checking).await;
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", false)]).await;
    let imported = holding(&world, &link, "a").await.id;
    assert_eq!(get(&world, imported).await.duplicate_candidates, [near]);
    let deleted = world.ledger.delete_transaction(&world.alice, near);
    deleted.await.unwrap();
    assert_eq!(
        get(&world, imported).await.duplicate_candidates,
        [far],
        "deleted by the person"
    );
    let deleted = world.ledger.delete_transaction(&world.alice, far);
    deleted.await.unwrap();
    let left = get(&world, imported).await;
    assert!(left.flags.is_empty(), "still flagged, with nothing left");

    let (world, link, entered, _) = super::lunch(false).await;
    apply(&world, &link, vec![record("b", 5, -1_250, "BISTRO", false)]).await;
    let next = holding(&world, &link, "b").await.id;
    assert_eq!(questions(&world, &link, next).await, 0);
    take_back(&world, &link, "a").await;
    assert_eq!(questions(&world, &link, entered).await, 1, "withdrawn");
    assert_eq!(questions(&world, &link, next).await, 1, "withdrawn");
}

/// The person takes the record `id` of `link` out of the transaction it joined; returns its own.
async fn taken_out(world: &World, link: &Link, id: &str) -> TransactionId {
    let joined = holding(world, link, id).await;
    let mut own = joined.sources.iter();
    let own = own.find(|one| one.connection == link.connection).unwrap();
    let (status, _) = unmerge(world, joined.id, own.id, None).await;
    assert_eq!(status, StatusCode::CREATED, "it joined none");
    holding(world, link, id).await.id
}

/// The one asked about is merged into another the person had said isn't the one entered: that
/// question is over, and the one entered is asked about with the next.
#[tokio::test]
async fn a_merge_of_two_reported_that_ends_a_question_asks_about_the_next() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 5, -1_250).await;
    let first = link(&world, &checking).await;
    let reported = |id, day, words| record(id, day, -1_250, words, false);
    apply(&world, &first, vec![reported("r0", 5, "CAFE")]).await;
    let told = holding(&world, &first, "r0").await.id;
    let (status, _) = dismiss(&world, told).await;
    assert_eq!(status, StatusCode::OK);
    let second = link(&world, &checking).await;
    apply(&world, &second, vec![reported("r1", 6, "BISTRO")]).await;
    // Alone near it, each joins the one before: the person takes it out.
    let near = taken_out(&world, &second, "r1").await;
    let next = vec![reported("r0", 5, "CAFE"), reported("r2", 8, "KIOSK")];
    apply(&world, &first, next).await;
    let far = taken_out(&world, &first, "r2").await;
    let about_entered = async || {
        let mut asked = asked(&world, &first).await;
        asked.retain(|(one, other)| *one == entered || *other == entered);
        asked
    };
    assert!(
        about_entered().await == BTreeSet::from([(near, entered)]),
        "not asked about with the nearest left"
    );

    let (status, _) = merge(&world, told, json!({"duplicate": near})).await;

    assert_eq!(status, StatusCode::OK);
    assert!(
        about_entered().await == BTreeSet::from([(far, entered)]),
        "nobody is asked about the next"
    );
}

/// The bank record a question was about leaves with an unbind: the one entered is asked about
/// with the next, which another provider of the account reports.
#[tokio::test]
async fn an_unbind_that_takes_the_other_side_asks_about_the_next() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 5, -1_250).await;
    let wrong = link(&world, &checking).await;
    apply(&world, &wrong, vec![record("a", 6, -1_250, "CAFE", false)]).await;
    let other = link(&world, &checking).await;
    let further = record("b", 1, -1_250, "BISTRO", false);
    apply(&world, &other, vec![further]).await;
    let near = holding(&world, &wrong, "a").await.id;
    let far = holding(&world, &other, "b").await.id;
    assert!(
        asked(&world, &wrong).await == BTreeSet::from([(near, entered)]),
        "not asked about with the nearest"
    );

    let syncs = world.server.app_state().sync;
    let unbound = syncs.unbind(&world.alice, wrong.provider_account.id, checking.id);
    assert_eq!(unbound.await.unwrap().transactions_deleted, 1);

    assert_eq!(questions(&world, &wrong, far).await, 1, "the next one");
    assert_eq!(
        questions(&world, &wrong, entered).await,
        1,
        "the entered one"
    );
}
