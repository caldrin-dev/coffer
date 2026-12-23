//! Every purchase exactly once: a fetch is placed as a whole, so neither the order of its
//! records nor a second provider loses or doubles one.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use super::{
    World, account, actions_for, apply, bound_link, only_transaction, record, transactions, window,
    world,
};
use coffer_domain::ids::TransactionId;
use coffer_domain::transactions::{Notes, TransactionFlag};
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use coffer_server::sync::apply::{Coverage, NormalizedTransaction};
use coffer_store::TransactionRecord;

const FARE: &str = "METRO TRANSIT FARE";
const TABLE: &str = "TST* HARBOR TABLE";

pub(super) fn fare(id: &str, day: i8, pending: bool) -> NormalizedTransaction {
    record(id, day, -290, FARE, pending)
}

pub(super) fn replacing(mut posted: NormalizedTransaction, hold: &str) -> NormalizedTransaction {
    posted.replaces_provider_id = Some(hold.into());
    posted
}

pub(super) async fn note(world: &World, id: TransactionId, text: &str) {
    let patch = TransactionPatch {
        notes: Patch::Set(text.into()),
        ..TransactionPatch::default()
    };
    world
        .ledger
        .update_transaction(&world.alice, id, patch)
        .await
        .unwrap();
}

pub(super) fn notes(one: &TransactionRecord) -> Option<&str> {
    one.notes.as_ref().map(Notes::as_str)
}

/// The ids of the records a transaction holds, sorted.
pub(super) fn records(one: &TransactionRecord) -> Vec<&str> {
    let mut ids: Vec<&str> = one
        .sources
        .iter()
        .map(|source| source.provider_txn_id.as_str())
        .collect();
    ids.sort_unstable();
    ids
}

pub(super) fn holding<'a>(all: &'a [TransactionRecord], record: &str) -> &'a TransactionRecord {
    all.iter()
        .find(|one| records(one).contains(&record))
        .unwrap_or_else(|| panic!("no transaction holds {record}"))
}

pub(super) fn flagged(one: &TransactionRecord) -> bool {
    one.flags.contains(&TransactionFlag::PossibleDuplicate)
}

pub(super) fn assert_none_flagged(all: &[TransactionRecord]) {
    for one in all {
        assert!(one.flags.is_empty(), "a transaction carries a flag");
    }
}

#[tokio::test]
async fn a_vanished_hold_is_not_another_shops_purchase() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let first_form = record("hold", 5, -500, "CARD CHECK HOLD", true);
    apply(&world, &link, vec![first_form], &[], window()).await;
    let held = only_transaction(&world, checking.id).await.id;

    let bought = record("t1", 7, -500, "CITY PARKING METER 40", false);
    let report = apply(&world, &link, vec![bought], &[], window()).await;
    assert_eq!((report.created, report.deleted), (1, 1));
    assert_eq!(report.possible_duplicates, 0, "the hold is gone");
    let only = only_transaction(&world, checking.id).await;
    assert_ne!(only.id, held, "the purchase has a transaction of its own");
    assert_eq!(actions_for(&world, only.id).await, ["transaction.import"]);
    assert_none_flagged(&[only]);
}

#[tokio::test]
async fn a_noted_hold_stays_beside_another_shops_purchase() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let first_form = record("hold", 5, -500, "CARD CHECK HOLD", true);
    apply(&world, &link, vec![first_form], &[], window()).await;
    let held = only_transaction(&world, checking.id).await.id;
    note(&world, held, "mine").await;

    let bought = record("t1", 7, -500, "CITY PARKING METER 40", false);
    apply(&world, &link, vec![bought.clone()], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    let purchase = holding(&all, "t1");
    assert_eq!(purchase.duplicate_candidates, [held]);
    assert_eq!(notes(purchase), None);

    // Nor does the hold nobody reports any more take the next purchase of its amount.
    let next = record("t2", 8, -500, "BREAKROOM VENDING", false);
    apply(&world, &link, vec![bought, next], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 3);
    assert_eq!(holding(&all, "t2").duplicate_candidates, [held]);
    let kept = all.iter().find(|one| one.id == held).unwrap();
    assert_eq!(notes(kept), Some("mine"));
    assert_eq!(kept.flags, [TransactionFlag::SourceRemoved]);
}

#[tokio::test]
async fn a_bill_like_a_noted_hold_gone_before_is_flagged() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let first_form = record("h1", 5, -6_000, TABLE, true);
    apply(&world, &link, vec![first_form], &[], window()).await;
    let held = only_transaction(&world, checking.id).await.id;
    note(&world, held, "mine").await;
    apply(&world, &link, Vec::new(), &[], window()).await;

    let posted = record("t1", 7, -7_080, TABLE, false);
    apply(&world, &link, vec![posted], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    assert_eq!(holding(&all, "t1").duplicate_candidates, [held]);
}

#[tokio::test]
async fn alike_holds_post_one_for_one() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let held = vec![fare("h1", 5, true), fare("h2", 5, true)];
    apply(&world, &link, held, &[], window()).await;
    let before = transactions(&world, checking.id).await;
    note(&world, before[0].id, "mine").await;

    let posted = vec![fare("t1", 6, false), fare("t2", 6, false)];
    let report = apply(&world, &link, posted, &[], window()).await;
    assert_eq!((report.attached, report.created), (2, 0));
    let after = transactions(&world, checking.id).await;
    let ids = |all: &[TransactionRecord]| {
        let mut ids: Vec<_> = all.iter().map(|one| one.id).collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(ids(&after), ids(&before));
    assert!(after.iter().all(|one| !one.pending));
    assert_none_flagged(&after);
    assert_eq!(after.iter().filter_map(notes).collect::<Vec<_>>(), ["mine"]);
}

#[tokio::test]
async fn two_tipped_bills_that_fit_both_holds_are_flagged() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let held = vec![
        record("h1", 5, -6_000, TABLE, true),
        record("h2", 6, -6_500, TABLE, true),
    ];
    apply(&world, &link, held, &[], window()).await;
    let holds = transactions(&world, checking.id).await;
    note(&world, holds[0].id, "mine").await;

    let posted = vec![
        record("t1", 7, -7_080, TABLE, false),
        record("t2", 8, -7_200, TABLE, false),
    ];
    apply(&world, &link, posted, &[], window()).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 3, "both bills, and the hold someone wrote on");
    for bill in ["t1", "t2"] {
        let bill = holding(&all, bill);
        assert_eq!(bill.duplicate_candidates, [holds[0].id]);
        assert!(flagged(bill));
    }
}

#[tokio::test]
async fn a_second_provider_doubles_no_repeated_purchase() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let known = vec![fare("a1", 5, false), fare("a2", 5, false)];
    apply(&world, &first, known, &[], window()).await;

    let again = vec![
        fare("b1", 5, false),
        fare("b2", 5, false),
        fare("b3", 6, false),
    ];
    let report = apply(&world, &second, again, &[], Coverage::Delta).await;
    assert_eq!((report.attached, report.created), (2, 1));
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 3, "the third is one only the second reports yet");
    assert_eq!(records(holding(&all, "b3")), ["b3"]);
    assert_none_flagged(&all);

    let late = vec![fare("a3", 6, false)];
    apply(&world, &first, late, &[], Coverage::Delta).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 3);
    assert_eq!(records(holding(&all, "a3")), ["a3", "b3"]);
}

/// Two fares of a day, one posted and one still pending, are the same two at both providers:
/// crossed, both would show the first one's day once the second posts.
#[tokio::test]
async fn a_second_provider_tells_a_posted_fare_from_a_pending_one() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let known = vec![fare("a2", 5, true), fare("a1", 5, false)];
    apply(&world, &first, known, &[], window()).await;
    let again = vec![fare("b1", 5, false), fare("b2", 5, true)];
    apply(&world, &second, again, &[], Coverage::Delta).await;

    let later = vec![fare("a1", 5, false), fare("a2", 8, false)];
    apply(&world, &first, later, &[], window()).await;
    let later = vec![fare("b2", 8, false)];
    apply(&world, &second, later, &[], Coverage::Delta).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    for (day, sources) in [(5, ["a1", "b1"]), (8, ["a2", "b2"])] {
        let one = holding(&all, sources[0]);
        assert_eq!(records(one), sources);
        assert_eq!(one.posted_on.day(), day);
    }
    assert_none_flagged(&all);
}

#[tokio::test]
async fn a_tipped_bill_posts_once_while_two_providers_report() {
    for (named, words) in [(true, TABLE), (false, TABLE), (false, "Harbor Table")] {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let second = bound_link(&world, &checking).await;
        let first_form = record("a-hold", 5, -5_000, TABLE, true);
        apply(&world, &first, vec![first_form], &[], window()).await;
        let first_form = record("b-hold", 5, -5_000, words, true);
        apply(&world, &second, vec![first_form], &[], Coverage::Delta).await;
        let held = only_transaction(&world, checking.id).await.id;

        let posted = record("a1", 7, -5_900, TABLE, false);
        apply(&world, &first, vec![posted], &[], window()).await;
        let one = only_transaction(&world, checking.id).await;
        assert_eq!((one.id, one.amount_minor), (held, -5_900));

        let mut posted = record("b1", 7, -5_900, words, false);
        if named {
            posted = replacing(posted, "b-hold");
        }
        apply(&world, &second, vec![posted], &["b-hold"], Coverage::Delta).await;
        let one = only_transaction(&world, checking.id).await;
        assert_eq!(one.id, held);
        assert_eq!(records(&one), ["a1", "b1"]);
        assert_none_flagged(&[one]);
    }
}

#[tokio::test]
async fn a_tipped_bill_beside_another_providers_hold_is_flagged() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let first_form = record("a-hold", 5, -5_000, TABLE, true);
    apply(&world, &first, vec![first_form], &[], window()).await;
    let held = only_transaction(&world, checking.id).await.id;

    // The second never showed it pending.
    let posted = record("b1", 7, -5_900, TABLE, false);
    apply(&world, &second, vec![posted], &[], Coverage::Delta).await;
    let all = transactions(&world, checking.id).await;
    assert_eq!(all.len(), 2);
    assert_eq!(holding(&all, "b1").duplicate_candidates, [held]);

    // The first posts it: the same purchase as the second's, and its hold is over.
    let posted = record("a1", 7, -5_900, TABLE, false);
    apply(&world, &first, vec![posted], &[], window()).await;
    let one = only_transaction(&world, checking.id).await;
    assert_eq!(records(&one), ["a1", "b1"]);
    assert_none_flagged(&[one]);
}

/// The first provider shows a bill only posted, in its own words, while the second still holds
/// it without the tip: nothing yet says they are one. Once the second posts the same amount,
/// whether under a new id or the one it had, they may be.
#[tokio::test]
async fn a_hold_that_posts_as_another_providers_amount_is_flagged() {
    for renamed in [true, false] {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let second = bound_link(&world, &checking).await;
        let first_form = record("b-hold", 5, -5_000, "Harbor Table", true);
        apply(&world, &second, vec![first_form], &[], Coverage::Delta).await;
        let held = only_transaction(&world, checking.id).await.id;
        let posted = record("a1", 7, -5_900, TABLE, false);
        apply(&world, &first, vec![posted], &[], window()).await;
        let all = transactions(&world, checking.id).await;
        let other = holding(&all, "a1").id;

        let (posted, gone): (_, &[&str]) = if renamed {
            let posted = record("b1", 7, -5_900, "Harbor Table", false);
            (replacing(posted, "b-hold"), &["b-hold"])
        } else {
            (record("b-hold", 7, -5_900, "Harbor Table", false), &[])
        };
        apply(&world, &second, vec![posted], gone, Coverage::Delta).await;
        let all = transactions(&world, checking.id).await;
        assert_eq!(all.len(), 2);
        let bill = all.iter().find(|one| one.id == held).unwrap();
        assert!(flagged(bill), "never a silent second transaction");
        assert_eq!(bill.duplicate_candidates, [other]);
    }
}

#[tokio::test]
async fn a_record_naming_its_hold_comes_before_any_guess() {
    for other_text in [FARE, "BREAKROOM VENDING"] {
        for other_first in [true, false] {
            let world = world().await;
            let checking = account(&world).await;
            let link = bound_link(&world, &checking).await;
            let first_form = fare("b1-hold", 5, true);
            apply(&world, &link, vec![first_form], &[], Coverage::Delta).await;
            let held = only_transaction(&world, checking.id).await.id;

            let mut batch = vec![
                replacing(fare("b1", 6, false), "b1-hold"),
                record("b2", 6, -290, other_text, false),
            ];
            if other_first {
                batch.reverse();
            }
            let report = apply(&world, &link, batch, &["b1-hold"], Coverage::Delta).await;
            assert_eq!((report.attached, report.created), (1, 1));
            let all = transactions(&world, checking.id).await;
            assert_eq!(all.len(), 2, "two purchases, two transactions");
            assert_eq!(holding(&all, "b1").id, held);
            assert_eq!(records(holding(&all, "b2")), ["b2"]);
            assert_none_flagged(&all);
        }
    }
}

/// Both forms of a purchase, new in one fetch, one naming the other: one transaction,
/// whichever comes first.
#[tokio::test]
async fn both_forms_in_one_fetch_are_one_when_one_names_the_other() {
    for posted_first in [true, false] {
        let world = world().await;
        let checking = account(&world).await;
        let link = bound_link(&world, &checking).await;
        let mut batch = vec![
            record("hold", 5, -100, "CITY FUEL 0071", true),
            replacing(record("t1", 7, -4_210, "CITY FUEL 0071", false), "hold"),
        ];
        if posted_first {
            batch.reverse();
        }
        apply(&world, &link, batch.clone(), &[], Coverage::Delta).await;
        let one = only_transaction(&world, checking.id).await;
        assert_eq!(records(&one), ["hold", "t1"]);
        assert_eq!((one.pending, one.amount_minor), (false, -4_210));
        apply(&world, &link, batch, &[], Coverage::Delta).await;
        assert_none_flagged(&[only_transaction(&world, checking.id).await]);
    }
}

/// One id twice in a fetch is one record, as it was last reported.
#[tokio::test]
async fn a_record_reported_twice_in_a_fetch_is_kept_once() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let batch = vec![
        record("t1", 5, -5_000, TABLE, true),
        record("t1", 6, -5_900, TABLE, false),
    ];
    apply(&world, &link, batch, &[], Coverage::Delta).await;
    let one = only_transaction(&world, checking.id).await;
    assert_eq!((one.pending, one.amount_minor), (false, -5_900));
    assert_eq!(records(&one), ["t1"]);
}
