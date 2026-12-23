//! What becomes of the pairs someone said are two purchases when transactions are merged.

use super::{World, account, dismiss, flag_with, get, link, merge, one_each, world};
use axum::http::StatusCode;
use coffer_domain::ids::TransactionId;
use coffer_domain::transactions::TransactionFlag;
use serde_json::json;

async fn kept_apart_from(world: &World, id: TransactionId) -> Vec<TransactionId> {
    let mut tx = world.server.store.begin().await.unwrap();
    tx.kept_apart_from(id).await.unwrap()
}

/// Flags the first with the second, and says they are two purchases.
async fn keep_apart(world: &World, one: TransactionId, other: TransactionId) {
    flag_with(world, one, &[other]).await;
    let (status, _) = dismiss(world, one).await;
    assert_eq!(status, StatusCode::OK);
}

/// Four purchases of one account, each of another connection.
async fn four() -> (World, [TransactionId; 4]) {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let mut links = Vec::new();
    for _ in 0..4 {
        links.push(link(&world, &checking).await);
    }
    let links: Vec<_> = links.iter().collect();
    let ids = one_each(&world, &links, &[-1, -2, -3, -4]).await;
    (world, ids.try_into().unwrap())
}

#[tokio::test]
async fn a_dismissed_pair_can_still_be_merged_which_forgets_it() {
    let (world, [target, duplicate, ..]) = four().await;
    keep_apart(&world, duplicate, target).await;
    assert_eq!(kept_apart_from(&world, target).await, [duplicate]);

    let (status, _) = merge(&world, target, json!({ "duplicate": duplicate })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(kept_apart_from(&world, target).await, []);
}

/// What the duplicate isn't, the target isn't either, unless the target has a question of
/// its own about it: nobody has answered that one.
#[tokio::test]
async fn a_merged_transactions_answers_move_to_the_target() {
    let (world, [target, duplicate, answered, asked]) = four().await;
    keep_apart(&world, duplicate, answered).await;
    keep_apart(&world, asked, duplicate).await;
    flag_with(&world, target, &[asked]).await;

    let (status, _) = merge(&world, target, json!({ "duplicate": duplicate })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(kept_apart_from(&world, target).await, [answered]);
    let after = get(&world, target).await;
    assert_eq!(after.duplicate_candidates, [asked], "its own question");
}

/// The target was already said not to be what the duplicate has a question about, from
/// either side: merging doesn't ask again.
#[tokio::test]
async fn a_merge_does_not_bring_back_an_answered_question() {
    let (world, [target, duplicate, listed, lister]) = four().await;
    keep_apart(&world, target, listed).await;
    keep_apart(&world, target, lister).await;
    flag_with(&world, duplicate, &[listed]).await;
    flag_with(&world, lister, &[duplicate]).await;

    let (status, _) = merge(&world, target, json!({ "duplicate": duplicate })).await;
    assert_eq!(status, StatusCode::OK);
    for (id, case) in [(target, "the target"), (lister, "the one listing it")] {
        let after = get(&world, id).await;
        assert_eq!(after.duplicate_candidates, [], "{case} asks nothing");
        let flagged = after.flags.contains(&TransactionFlag::PossibleDuplicate);
        assert!(!flagged, "{case} has no flag left");
    }
}
