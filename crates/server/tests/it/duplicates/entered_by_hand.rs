//! A purchase entered by hand that a bank reports too (spec §8.4, M9): a sync asks about it, so
//! does entering it, and merging the two keeps what the person did, whatever the bank does later.

use axum::http::StatusCode;
use coffer_domain::ids::TransactionId;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{ReviewStatus, SplitInput, TransactionOrigin};
use coffer_server::ledger::transactions::{NewManualTransactionInput, Patch, TransactionPatch};
use coffer_server::sync::apply::{AccountBatch, Coverage, apply_account_batch};
use coffer_store::{AccountRecord, TransactionRecord};
use jiff::civil::date;
use serde_json::json;

use super::{
    Link, World, account, apply, category, dismiss, get, holding, link, merge, patch, record,
    transactions, unmerge, world,
};

async fn enter(world: &World, account: &AccountRecord, day: i8, minor_units: i64) -> TransactionId {
    let input = NewManualTransactionInput {
        account: account.id,
        posted_on: date(2026, 10, day),
        minor_units,
        description: "Lunch".into(),
        payee: Some("Corner cafe".into()),
        memo: None,
        notes: Some("with Sam".into()),
    };
    let entered = world
        .ledger
        .create_manual_transaction(&world.alice, input, None);
    entered.await.unwrap().id
}

/// A lunch of 12.50 entered on the 2nd in an account then linked, and what the bank says of it.
async fn lunch(pending: bool) -> (World, Link, TransactionId, TransactionId) {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 2, -1_250).await;
    let link = link(&world, &checking).await;
    apply(
        &world,
        &link,
        vec![record("a", 3, -1_250, "CAFE 0042", pending)],
    )
    .await;
    let imported = holding(&world, &link, "a").await.id;
    (world, link, entered, imported)
}

/// The bank takes back the record `id`.
async fn take_back(world: &World, link: &Link, id: &str) {
    let batch = AccountBatch {
        provider_account: link.provider_account.clone(),
        account: Some(link.account.clone()),
        transactions: Vec::new(),
        removed: vec![id.into()],
        coverage: Coverage::Delta,
        unusable: Vec::new(),
    };
    let mut tx = world.server.store.begin().await.unwrap();
    let now = world.server.clock.now();
    apply_account_batch(&mut tx, now, link.connection, batch)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// How many questions name `id`, on either side.
async fn questions(world: &World, link: &Link, id: TransactionId) -> usize {
    let all = transactions(world, link.account.id).await;
    let own = |one: &&TransactionRecord| one.id == id;
    let listed = all.iter().find(own).unwrap().duplicate_candidates.len();
    let listing = all
        .iter()
        .filter(|one| one.duplicate_candidates.contains(&id));
    listed + listing.count()
}

#[tokio::test]
async fn a_new_record_and_a_new_amount_are_asked_about_once() {
    let (world, link, entered, imported) = lunch(false).await;
    assert_eq!(get(&world, imported).await.duplicate_candidates, [entered]);

    let dinner = |amount| record("b", 9, amount, "BISTRO", false);
    apply(&world, &link, vec![dinner(-4_000)]).await;
    let bistro = holding(&world, &link, "b").await.id;
    assert_eq!(questions(&world, &link, bistro).await, 0);
    let (other_world, other_link, _, _) = lunch(false).await;
    drop((other_world, other_link));

    // One whose amount becomes that of a purchase entered by hand.
    let world = super::world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 9, -4_500).await;
    let link = super::link(&world, &checking).await;
    apply(&world, &link, vec![dinner(-4_000)]).await;
    assert_eq!(questions(&world, &link, entered).await, 0, "another amount");
    apply(&world, &link, vec![dinner(-4_500)]).await;
    assert_eq!(questions(&world, &link, entered).await, 1, "with its tip");
    apply(&world, &link, vec![dinner(-4_500)]).await;
    assert_eq!(questions(&world, &link, entered).await, 1, "reported again");
}

#[tokio::test]
async fn entering_what_a_bank_reported_before_is_asked_about() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let link = link(&world, &checking).await;
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", false)]).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(link.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();

    let entered = enter(&world, &checking, 2, -1_250).await;

    let imported = holding(&world, &link, "a").await.id;
    assert_eq!(get(&world, entered).await.duplicate_candidates, [imported]);
}

#[tokio::test]
async fn what_is_no_duplicate_is_never_asked_again() {
    let (world, link, entered, imported) = lunch(false).await;
    dismiss(&world, imported).await;
    assert_eq!(questions(&world, &link, entered).await, 0, "dismissed");

    for text in ["CAFE 0042 SPRINGFIELD", "CORNER CAFE LUNCH"] {
        apply(&world, &link, vec![record("a", 3, -1_250, text, false)]).await;
        assert_eq!(questions(&world, &link, entered).await, 0, "reworded");
    }
}

/// Split and reviewed, it is asked about, and merged either way it keeps all of that while the
/// bank says the rest.
#[tokio::test]
async fn merging_either_way_keeps_the_persons_work_and_follows_the_bank() {
    for (case, person_first) in [("into theirs", true), ("into the bank's", false)] {
        let (world, link, entered, imported) = lunch(true).await;
        let food = category(&world, "Food").await;
        let split = SplitInput {
            category: food,
            minor_units: -1_250,
            goal: None,
        };
        let work = TransactionPatch {
            review: Some(ReviewStatus::Reviewed),
            splits: Some(vec![split]),
            ..TransactionPatch::default()
        };
        patch(&world, entered, work).await;

        let (target, duplicate) = if person_first {
            (entered, imported)
        } else {
            (imported, entered)
        };
        let (status, merged) = merge(&world, target, json!({"duplicate": duplicate})).await;
        assert_eq!(status, StatusCode::OK, "{case}");
        assert_eq!(merged["id"], entered.to_string(), "{case}");
        assert_eq!(merged["entered_by_hand"], true, "{case}");
        let all = transactions(&world, link.account.id).await;
        assert_eq!(all.len(), 1, "{case}");
        let shown = &all[0];
        assert!(shown.flags.is_empty(), "{case}");
        assert!(
            shown.pending && shown.posted_on == date(2026, 10, 3),
            "{case}"
        );
        assert_eq!(shown.raw_description.as_str(), "CAFE 0042", "{case}");

        // It posts with a tip, under a new id, as an imported one.
        let mut posted = record("b", 4, -1_400, "CAFE 0042", false);
        posted.replaces_provider_id = Some("a".into());
        apply(&world, &link, vec![posted]).await;
        let all = transactions(&world, link.account.id).await;
        assert_eq!(all.len(), 1, "{case}: posted");
        let shown = &all[0];
        assert!(!shown.pending && shown.amount_minor == -1_400, "{case}");
        assert_eq!(shown.splits[0].minor_units, -1_400, "{case}");
        assert_eq!(shown.splits[0].category, food, "{case}");
        assert_eq!(shown.review, ReviewStatus::Reviewed, "{case}");
        let notes = shown.notes.as_ref().map(|notes| notes.as_str());
        assert_eq!(notes, Some("with Sam"), "{case}");
        let payee = shown.payee.as_ref().map(|payee| payee.as_str());
        assert_eq!(payee, Some("Corner cafe"), "{case}");

        let deleted = world.ledger.delete_transaction(&world.alice, entered);
        assert!(deleted.await.is_err(), "{case}: it holds a record");
    }
}

#[tokio::test]
async fn work_on_both_sides_is_never_dropped_unasked() {
    let (world, link, entered, imported) = lunch(false).await;
    let note = TransactionPatch {
        notes: Patch::Set("on the bank's".into()),
        ..TransactionPatch::default()
    };
    patch(&world, imported, note).await;

    for (case, target, duplicate, discard) in [
        ("into theirs", entered, imported, false),
        ("into the bank's", imported, entered, false),
        // It says to drop the person's, which stays: not the other one's instead.
        ("into the bank's, discarding", imported, entered, true),
    ] {
        let body = json!({"duplicate": duplicate, "discard_duplicate_state": discard});
        let (status, problem) = merge(&world, target, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{case}");
        assert_eq!(problem["code"], "merge_conflict", "{case}");
    }
    assert_eq!(transactions(&world, link.account.id).await.len(), 2);
    let body = json!({"duplicate": imported, "discard_duplicate_state": true});
    let (status, merged) = merge(&world, entered, body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(merged["notes"], "with Sam");
}

/// A hold merged into it that the bank then drops, with nothing in its place.
#[tokio::test]
async fn a_record_taken_back_leaves_what_the_person_entered() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let input = NewManualTransactionInput {
        account: checking.id,
        posted_on: date(2026, 10, 2),
        minor_units: -1_250,
        description: "Lunch".into(),
        payee: None,
        memo: None,
        notes: None,
    };
    let entered = world
        .ledger
        .create_manual_transaction(&world.alice, input, None);
    let entered = entered.await.unwrap();
    let link = link(&world, &checking).await;
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", true)]).await;
    let imported = holding(&world, &link, "a").await.id;
    merge(&world, entered.id, json!({"duplicate": imported})).await;
    apply(&world, &link, vec![record("a", 3, -1_300, "CAFE", true)]).await;
    assert_eq!(get(&world, entered.id).await.amount_minor, -1_300);

    take_back(&world, &link, "a").await;

    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 1, "a bank deletes nothing a person entered");
    let left = &all[0];
    assert_eq!(left.origin, TransactionOrigin::Manual);
    assert!(left.flags.is_empty() && !left.pending);
    assert_eq!(left.amount_minor, entered.amount.minor_units);
    assert_eq!(left.posted_on, entered.posted_on);
    assert_eq!(left.raw_description.as_str(), "Lunch");
    let deleted = world.ledger.delete_transaction(&world.alice, left.id);
    deleted.await.unwrap();
}

#[tokio::test]
async fn un_merging_gives_each_its_own_and_tells_them_apart() {
    let (world, link, entered, imported) = lunch(false).await;
    merge(&world, entered, json!({"duplicate": imported})).await;
    let source = get(&world, entered).await.sources[0].id;

    let (status, moved) = unmerge(&world, entered, source, None).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(moved["description"], "CAFE 0042");
    let left = get(&world, entered).await;
    assert_eq!(left.origin, TransactionOrigin::Manual);
    assert_eq!(left.raw_description.as_str(), "Lunch");
    assert_eq!(left.posted_on, date(2026, 10, 2));
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", false)]).await;
    assert_eq!(questions(&world, &link, entered).await, 0, "answered");
}

/// Two alike, merged crosswise: the others are asked about together, not both with the first.
#[tokio::test]
async fn what_a_merge_leaves_over_is_paired_again() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let first = enter(&world, &checking, 2, -400).await;
    let second = enter(&world, &checking, 2, -400).await;
    let link = link(&world, &checking).await;
    let coffee = |id| record(id, 2, -400, "CAFE", false);
    apply(&world, &link, vec![coffee("a"), coffee("b")]).await;
    let all = transactions(&world, checking.id).await;
    let of_second = |one: &&TransactionRecord| one.duplicate_candidates == [second];
    let asks_second = all.iter().find(of_second).unwrap().id;

    merge(&world, first, json!({"duplicate": asks_second})).await;

    assert_eq!(questions(&world, &link, first).await, 0);
    assert_eq!(questions(&world, &link, second).await, 1);
}
