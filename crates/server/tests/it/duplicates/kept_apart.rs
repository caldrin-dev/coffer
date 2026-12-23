//! What becomes of the pairs someone said are two purchases when transactions are merged and
//! un-merged.

use super::{
    World, account, apply, dismiss, flag_with, get, holding, last_event, link, merge, one_each,
    record, unmerge, world,
};
use axum::http::StatusCode;
use coffer_domain::audit::AuditValue;
use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_domain::transactions::TransactionFlag;
use jiff::SignedDuration;
use jiff::civil::date;
use serde_json::json;

async fn kept_apart_from(world: &World, id: TransactionId) -> Vec<TransactionId> {
    let mut tx = world.server.store.begin().await.unwrap();
    tx.kept_apart_from(id).await.unwrap()
}

/// Checks that `id` is known not to be `others`, and nothing else.
async fn assert_apart(world: &World, id: TransactionId, others: &[TransactionId], case: &str) {
    let mut others = others.to_vec();
    others.sort_unstable();
    assert!(kept_apart_from(world, id).await == others, "{case}");
}

/// Flags the first with the second, and says they are two purchases.
async fn keep_apart(world: &World, one: TransactionId, other: TransactionId) {
    flag_with(world, one, &[other]).await;
    let (status, _) = dismiss(world, one).await;
    assert_eq!(status, StatusCode::OK);
}

/// Purchases of one account, each of another connection.
async fn purchases<const MANY: usize>() -> (World, [TransactionId; MANY]) {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let mut links = Vec::new();
    for _ in 0..MANY {
        links.push(link(&world, &checking).await);
    }
    let links: Vec<_> = links.iter().collect();
    let amounts: Vec<i64> = (-9..).take(MANY).collect();
    let ids = one_each(&world, &links, &amounts).await;
    (world, ids.try_into().unwrap())
}

async fn merge_into(world: &World, target: TransactionId, duplicate: TransactionId) {
    let (status, _) = merge(world, target, json!({ "duplicate": duplicate })).await;
    assert_eq!(status, StatusCode::OK);
}

/// The only record of `id`.
async fn record_of(world: &World, id: TransactionId) -> SourceRecordId {
    let [source] = get(world, id).await.sources.try_into().unwrap();
    source.id
}

/// Un-merges `source` from `id`: the transaction it is in now.
async fn move_out(world: &World, id: TransactionId, source: SourceRecordId) -> TransactionId {
    let (status, body) = unmerge(world, id, source, None).await;
    assert_eq!(status, StatusCode::CREATED);
    body["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn a_dismissed_pair_can_still_be_merged_which_forgets_it() {
    let (world, [target, duplicate]) = purchases().await;
    keep_apart(&world, duplicate, target).await;
    assert_apart(&world, target, &[duplicate], "dismissed").await;

    merge_into(&world, target, duplicate).await;
    assert_apart(&world, target, &[], "merged").await;
}

/// What the duplicate isn't, the target isn't either, unless the target has a question of
/// its own about it: nobody has answered that one.
#[tokio::test]
async fn a_merged_transactions_answers_move_to_the_target() {
    let (world, [target, duplicate, answered, asked]) = purchases().await;
    keep_apart(&world, duplicate, answered).await;
    keep_apart(&world, asked, duplicate).await;
    flag_with(&world, target, &[asked]).await;

    merge_into(&world, target, duplicate).await;
    assert_apart(&world, target, &[answered], "what the duplicate wasn't").await;
    let after = get(&world, target).await;
    assert!(after.duplicate_candidates == [asked], "its own question");

    let event = last_event(&world, target, "transaction.merge").await;
    let audited = event.changes.iter();
    let audited = audited.filter(|(name, _)| *name == "kept_apart_from");
    let audited: Vec<_> = audited.map(|(_, change)| change.after.clone()).collect();
    assert!(
        audited == [AuditValue::Text(answered.to_string())],
        "the audit entry names the answer it took on"
    );
}

/// The target was already said not to be what the duplicate has a question about, from
/// either side: merging doesn't ask again.
#[tokio::test]
async fn a_merge_does_not_bring_back_an_answered_question() {
    let (world, [target, duplicate, listed, asking]) = purchases().await;
    keep_apart(&world, target, listed).await;
    keep_apart(&world, target, asking).await;
    flag_with(&world, duplicate, &[listed]).await;
    flag_with(&world, asking, &[duplicate]).await;

    merge_into(&world, target, duplicate).await;
    for (id, case) in [(target, "the target"), (asking, "the one listing it")] {
        let after = get(&world, id).await;
        assert!(after.duplicate_candidates.is_empty(), "{case} asks nothing");
        let flagged = after.flags.contains(&TransactionFlag::PossibleDuplicate);
        assert!(!flagged, "{case} has no flag left");
    }
}

/// A merge undone at once leaves both with the answers they had, standing or lapsed, and the
/// one that they are two.
#[tokio::test]
async fn an_unmerge_gives_back_the_answers_of_before_the_merge() {
    let (world, [target, duplicate, own, theirs, both, asked, lapsed]) = purchases().await;
    keep_apart(&world, target, own).await;
    keep_apart(&world, theirs, duplicate).await;
    keep_apart(&world, target, both).await;
    keep_apart(&world, duplicate, both).await;
    keep_apart(&world, duplicate, asked).await;
    flag_with(&world, target, &[asked]).await;
    keep_apart(&world, duplicate, lapsed).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.lapse_answers(lapsed).await.unwrap();
    tx.commit().await.unwrap();

    let source = record_of(&world, duplicate).await;
    merge_into(&world, target, duplicate).await;
    let case = "the lapsed one doesn't stand again";
    assert_apart(&world, target, &[own, theirs, both], case).await;
    let split = move_out(&world, target, source).await;

    assert_apart(&world, target, &[own, both, split], "the one kept").await;
    let given_back = [theirs, both, asked, target];
    assert_apart(&world, split, &given_back, "the one split off").await;
    let mut tx = world.server.store.begin().await.unwrap();
    let account = tx.get_transaction(target).await.unwrap().account;
    let pairs = tx.kept_apart(account).await.unwrap();
    let of_lapsed: Vec<_> = pairs.iter().filter(|side| side.from == lapsed).collect();
    assert!(
        of_lapsed.len() == 1 && of_lapsed[0].transaction == split && of_lapsed[0].lapsed,
        "the lapsed one is given back lapsed"
    );
}

/// Merged one into the next, or both sides of an answer into others: each gets its own back.
#[tokio::test]
async fn answers_find_their_way_back_through_several_merges() {
    let (world, [last, between, first, of_first, of_between]) = purchases().await;
    let sources = [
        record_of(&world, between).await,
        record_of(&world, first).await,
    ];
    keep_apart(&world, first, of_first).await;
    merge_into(&world, between, first).await;
    keep_apart(&world, between, of_between).await;
    world.server.clock.advance(SignedDuration::from_secs(60));
    merge_into(&world, last, between).await;
    assert_apart(&world, last, &[of_first, of_between], "all of them").await;

    let first = move_out(&world, last, sources[1]).await;
    assert_apart(&world, first, &[of_first, last], "the first").await;
    assert_apart(&world, last, &[of_between, first], "without the first").await;
    let between = move_out(&world, last, sources[0]).await;
    assert_apart(&world, between, &[of_between, last], "the one between").await;
    assert_apart(&world, last, &[first, between], "the last").await;

    let (world, [one, other, into_one, into_other]) = purchases().await;
    let sources = [
        record_of(&world, into_one).await,
        record_of(&world, into_other).await,
    ];
    keep_apart(&world, into_one, into_other).await;
    merge_into(&world, one, into_one).await;
    merge_into(&world, other, into_other).await;
    assert_apart(&world, one, &[other], "both merged").await;
    let into_one = move_out(&world, one, sources[0]).await;
    assert_apart(&world, one, &[into_one], "one side back").await;
    assert_apart(&world, other, &[into_one], "the other still merged").await;
    let into_other = move_out(&world, other, sources[1]).await;
    assert_apart(&world, other, &[into_other], "both sides back").await;
    assert_apart(&world, into_other, &[into_one, other], "as before").await;
}

/// The one kept may be left with the other's record: the answers go with the records they were
/// about, not with the transaction.
#[tokio::test]
async fn an_answer_goes_with_the_record_it_was_about() {
    let (world, [target, duplicate, own, theirs]) = purchases().await;
    let source = record_of(&world, target).await;
    keep_apart(&world, target, own).await;
    keep_apart(&world, duplicate, theirs).await;
    merge_into(&world, target, duplicate).await;
    let split = move_out(&world, target, source).await;
    assert_apart(
        &world,
        split,
        &[own, target],
        "a merge undone from the other end",
    )
    .await;
    assert_apart(&world, target, &[theirs, split], "the one left").await;

    // A sync joins the second provider's record after the answer, which wasn't about it.
    for first_leaves in [true, false] {
        let world = world_with_a_late_record().await;
        let (target, other) = (world.target, world.other);
        let leaves = usize::from(!first_leaves);
        let split = move_out(&world.world, target, world.sources[leaves]).await;
        let (told, untold) = if first_leaves {
            (split, target)
        } else {
            (target, split)
        };
        let case = "the record the answer was about";
        assert_apart(&world.world, told, &[other, untold], case).await;
        assert_apart(&world.world, untold, &[told], "the one that came later").await;
    }
}

struct LateRecord {
    world: World,
    target: TransactionId,
    other: TransactionId,
    /// The one there at the answer, then the one that came later.
    sources: [SourceRecordId; 2],
}

/// A purchase told apart from another, which a second provider reports afterwards.
async fn world_with_a_late_record() -> LateRecord {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let first = link(&world, &checking).await;
    let second = link(&world, &checking).await;
    let elsewhere = link(&world, &checking).await;
    let ids = one_each(&world, &[&first, &elsewhere], &[-5, -6]).await;
    keep_apart(&world, ids[0], ids[1]).await;
    let early = record_of(&world, ids[0]).await;
    world.server.clock.advance(SignedDuration::from_secs(60));
    apply(
        &world,
        &second,
        vec![record("p-2", 10, -5, "HARDWARE", false)],
    )
    .await;
    let joined = holding(&world, &second, "p-2").await;
    assert!(joined.id == ids[0], "the sync joins it");
    let late = joined.sources.iter().find(|source| source.id != early);
    LateRecord {
        target: ids[0],
        other: ids[1],
        sources: [early, late.unwrap().id],
        world,
    }
}

/// Whichever of two merged transactions began as a hold, the purchase did. Once they are two
/// again nobody knows it of the one kept, and saying so could hide another form of it.
#[tokio::test]
async fn a_merged_hold_is_remembered_until_it_is_unmerged() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let first = link(&world, &checking).await;
    let second = link(&world, &checking).await;
    let target = one_each(&world, &[&first], &[-5]).await[0];
    let hold = |pending| vec![record("hold", 10, -6, "HARDWARE", pending)];
    apply(&world, &second, hold(true)).await;
    apply(&world, &second, hold(false)).await;
    let duplicate = holding(&world, &second, "hold").await.id;
    let source = record_of(&world, duplicate).await;

    let began = async || {
        let day = date(2026, 10, 10);
        let mut tx = world.server.store.begin().await.unwrap();
        let rows = tx.match_candidates(checking.id, day, day).await.unwrap();
        let row = rows.iter().find(|row| row.transaction == target);
        row.unwrap().began_as_hold
    };
    assert!(!began().await, "it was always posted");
    merge_into(&world, target, duplicate).await;
    assert!(began().await, "the one merged into it was a hold");
    move_out(&world, target, source).await;
    assert!(!began().await, "that one has gone");
}
