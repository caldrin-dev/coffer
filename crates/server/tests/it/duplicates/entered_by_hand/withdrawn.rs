//! A bank that takes back the last record of a purchase someone entered by hand (spec §8.4,
//! M9): it stays as any hold a person worked on does, so what the bank reports next finds it.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::transactions::{TransactionFlag, TransactionOrigin};
use coffer_server::http::router;
use coffer_server::ledger::transactions::NewManualTransactionInput;
use coffer_store::TransactionRecord;
use jiff::civil::date;
use secrecy::ExposeSecret as _;
use serde_json::json;
use tower::ServiceExt as _;

use super::{enter, take_back};
use crate::duplicates::{
    Link, World, account, apply, get, holding, link, merge, patch, record, transactions, unmerge,
    world,
};
use coffer_domain::ids::TransactionId;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};

/// Unbinding the account once the bank withdrew the record leaves the entry as the bank last
/// showed it, and the person can still delete it.
#[tokio::test]
async fn an_unbind_after_a_withdrawal_leaves_the_entry_as_it_was_and_deletable() {
    let (world, link, entered) = withdrawn(true).await;
    let before = get(&world, entered).await;
    assert_eq!(before.raw_description.as_str(), "CAFE");

    let syncs = world.server.app_state().sync;
    let unbound = syncs.unbind(&world.alice, link.provider_account.id, link.account.id);
    unbound.await.unwrap();

    let after = get(&world, entered).await;
    assert!(after == before, "the unbind changed it");
    let deleted = world.ledger.delete_transaction(&world.alice, entered);
    deleted.await.unwrap();
}

/// A hold of 4 October the bank has taken back, that a person worked on: they merged it into
/// what they had entered on the 2nd, without a word more, or else they wrote a note on it.
async fn withdrawn(entered_by_hand: bool) -> (World, Link, TransactionId) {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = if entered_by_hand {
        let input = NewManualTransactionInput {
            account: checking.id,
            posted_on: date(2026, 10, 2),
            minor_units: -1_250,
            description: "Lunch".into(),
            payee: None,
            memo: None,
            notes: None,
        };
        let ledger = &world.ledger;
        let made = ledger.create_manual_transaction(&world.alice, input, None);
        Some(made.await.unwrap().id)
    } else {
        None
    };
    let link = link(&world, &checking).await;
    apply(&world, &link, vec![record("a", 4, -1_250, "CAFE", true)]).await;
    let hold = holding(&world, &link, "a").await.id;
    let kept = if let Some(entered) = entered {
        let (status, _) = merge(&world, entered, json!({"duplicate": hold})).await;
        assert_eq!(status, StatusCode::OK);
        entered
    } else {
        let note = TransactionPatch {
            notes: Patch::Set("with Sam".into()),
            ..TransactionPatch::default()
        };
        patch(&world, hold, note).await;
        hold
    };
    take_back(&world, &link, "a").await;
    (world, link, kept)
}

/// What the account shows of the purchase, whoever entered it: each transaction, whether it is
/// `kept`, and how many others it is asked about with.
fn shape(all: &[TransactionRecord], kept: TransactionId) -> Vec<impl PartialEq + use<>> {
    let shown = all.iter().map(|one| {
        (
            one.id == kept,
            (one.origin, one.pending, one.posted_on, one.amount_minor),
            one.raw_description.as_str().to_owned(),
            one.flags.clone(),
            (one.sources.len(), one.duplicate_candidates.len()),
        )
    });
    shown.collect()
}

/// The bank drops the hold in one sync and posts the purchase in a later one, up to three days
/// after the hold or with a tip: it joins, or is asked about, as for a hold with a note.
#[tokio::test]
async fn what_posts_later_finds_the_one_entered_as_it_finds_a_hold_with_a_note() {
    for (case, day, amount, words, stand) in [
        ("three days later", 7, -1_250, "CAFE", 1),
        ("with its tip", 5, -1_400, "CAFE", 2),
        ("in other words", 5, -1_250, "BISTRO", 2),
    ] {
        let mut shapes = Vec::new();
        for entered_by_hand in [true, false] {
            let (world, link, kept) = withdrawn(entered_by_hand).await;
            let before = transactions(&world, link.account.id).await;
            assert_eq!(before.len(), 1, "{case}: before");

            apply(&world, &link, vec![record("b", day, amount, words, false)]).await;

            let all = transactions(&world, link.account.id).await;
            assert_eq!(all.len(), stand, "{case}, entered: {entered_by_hand}");
            let asked = all.iter().any(|one| !one.duplicate_candidates.is_empty());
            assert!(
                all.len() == 1 || asked,
                "{case}, entered: {entered_by_hand}: twice in silence"
            );
            shapes.push((shape(&before, kept), shape(&all, kept)));
        }
        assert!(shapes[0] == shapes[1], "{case}: not as a hold with a note");
    }
}

/// It shows what the bank last said, flagged, until a person takes a record out of it: then it
/// is what they typed.
#[tokio::test]
async fn it_stays_as_the_bank_last_showed_it_until_its_record_is_un_merged() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 2, -1_250).await;
    let link = link(&world, &checking).await;
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", true)]).await;
    let hold = holding(&world, &link, "a").await.id;
    merge(&world, entered, json!({"duplicate": hold})).await;
    apply(&world, &link, vec![record("a", 3, -1_300, "CAFE", true)]).await;

    take_back(&world, &link, "a").await;

    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 1, "a bank deletes nothing a person entered");
    let left = &all[0];
    assert!(left.id == entered && left.entered_by_hand && left.pending);
    assert_eq!(left.origin, TransactionOrigin::Imported);
    assert_eq!(left.flags, [TransactionFlag::SourceRemoved]);
    assert_eq!(left.amount_minor, -1_300);
    assert_eq!(left.posted_on, date(2026, 10, 3));
    assert_eq!(left.raw_description.as_str(), "CAFE");

    apply(&world, &link, vec![record("b", 5, -1_300, "CAFE", false)]).await;
    let posted = get(&world, entered).await;
    assert!(posted.flags.is_empty() && !posted.pending, "it posted");
    let (status, _) = unmerge(&world, entered, posted.sources[0].id, None).await;

    assert_eq!(status, StatusCode::CREATED);
    let typed = get(&world, entered).await;
    assert_eq!(typed.origin, TransactionOrigin::Manual);
    assert!(typed.flags.is_empty() && !typed.pending, "as typed");
    assert_eq!(typed.amount_minor, -1_250);
    assert_eq!(typed.posted_on, date(2026, 10, 2));
    assert_eq!(typed.raw_description.as_str(), "Lunch");
}

async fn delete(world: &World, id: TransactionId) -> StatusCode {
    let request = Request::builder()
        .method(Method::DELETE)
        .uri(format!("/api/v1/transactions/{id}"))
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", world.write.expose_secret()),
        )
        .body(Body::empty())
        .unwrap();
    let app = router(world.server.app_state());
    app.oneshot(request).await.unwrap().status()
}

/// Left with no record of the bank's, it is deleted like any entered by hand. An imported one
/// that a person only worked on isn't.
#[tokio::test]
async fn it_is_deleted_by_hand_once_no_record_is_left() {
    for (case, entered_by_hand, answer, stand) in [
        ("entered by hand", true, StatusCode::NO_CONTENT, 0),
        ("imported, with a note", false, StatusCode::CONFLICT, 1),
    ] {
        let (world, link, kept) = withdrawn(entered_by_hand).await;

        assert_eq!(delete(&world, kept).await, answer, "{case}");

        let left = transactions(&world, link.account.id).await;
        assert_eq!(left.len(), stand, "{case}");
    }
}
