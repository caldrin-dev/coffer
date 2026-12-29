//! What one file proves: two purchases it lists are two (§5.1). The preview, the receipt, the
//! refusal of a merge and the list of possible duplicates all go by the same purchases.

use coffer_domain::transactions::TransactionFlag;
use coffer_server::ledger::LedgerError;
use coffer_server::sync::statements::Target;
use coffer_store::TransactionRecord;
use jiff::civil::date;

use super::{COFFEE, STORE, TAKE_APART, file, world};

const TIPPED: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
const MORE: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,13.20,Ada";

/// Two purchases of 12.00, of which the first was merged with its correction, so only the second
/// says 12.00. A file that lists 12.00 and 13.20 is about the second.
#[tokio::test]
async fn a_file_proves_apart_the_twin_that_shows_its_line() {
    let world = world().await;
    let card = world.card(&[STORE, STORE]).await;
    let twins = world.costing(card, 1200).await;
    let (first, second) = (twins[0].id, twins[1].id);
    world.land(&[TIPPED], card).await;
    let tipped = world.costing(card, 1440).await[0].id;
    world.merge(first, tipped).await;
    world.land(&[MORE], card).await;
    let more = world.costing(card, 1320).await[0].id;

    let both = world.land(&[STORE, MORE], card).await.receipt;
    assert_eq!((both.new, both.already_there), (0, 2));
    assert!(both.merged_but_two.is_empty() && both.listed_as_before.is_empty());
    for (kept, gone) in [(second, more), (more, second)] {
        let ledger = &world.server.ledger;
        let merged = ledger.merge(&world.alice, kept, gone, false).await;
        assert!(
            matches!(merged, Err(LedgerError::Invalid(_))),
            "one is lost"
        );
    }
    assert_eq!(world.spent(card).await, 1440 + 1200 + 1320);
}

/// 12.00 and 14.40 came in two files, so coffer asks. Then one file lists both: they are two, and
/// nothing is left to ask.
#[tokio::test]
async fn a_file_that_lists_both_answers_the_question() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let asked = world.land(&[TIPPED], card).await.receipt;
    assert_eq!(asked.to_check, 1);

    let both = world.land(&[STORE, TIPPED], card).await.receipt;
    assert_eq!((both.new, both.to_check), (0, 0));
    for one in world.purchases(card).await {
        assert_eq!(one.flags, []);
        assert_eq!(one.duplicate_candidates, []);
    }
    assert_eq!(world.spent(card).await, 1200 + 1440);
}

/// A file answers only what it proves: of the two that a line may be, it lists one.
#[tokio::test]
async fn a_file_that_lists_one_of_two_leaves_the_other_question() {
    let world = world().await;
    let card = world.card(&[STORE, MORE]).await;
    let (store, more) = (
        world.costing(card, 1200).await[0].id,
        world.costing(card, 1320).await[0].id,
    );
    world.land(&[TIPPED], card).await;
    let tipped = world.costing(card, 1440).await[0].id;
    let mut asked = world.one(tipped).await.duplicate_candidates;
    asked.sort_unstable();
    assert_eq!(asked, [store.min(more), store.max(more)]);

    let done = world.land(&[STORE, TIPPED], card).await.receipt;
    assert_eq!(done.to_check, 1);
    let left = world.one(tipped).await;
    assert_eq!(left.duplicate_candidates, [more]);
    assert_eq!(left.flags, [TransactionFlag::PossibleDuplicate]);
    // The same file with one more line changes nothing about that.
    world.land(&[STORE, TIPPED, COFFEE], card).await;
    assert_eq!(world.one(tipped).await, left);
}

/// `STORE`, cleared a day later.
const LATER: &str = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,12.00,Ada";
const LAST: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,15.00,Ada";

/// Three of 12.00, then a file with two of them and 14.40: coffer asks whether that is the third.
/// The first is corrected after that, so of the two that file listed one shows something else now.
/// It still listed the first and the second, never the third, which a person may merge.
#[tokio::test]
async fn a_file_lists_the_twins_that_showed_its_lines_when_it_came() {
    for turned in [false, true] {
        let world = world().await;
        let card = world.card(&[STORE, STORE, STORE]).await;
        let twins = world.costing(card, 1200).await;
        let (first, second, third) = (twins[0].id, twins[1].id, twins[2].id);
        world.land(&[STORE, STORE, TIPPED], card).await;
        let tipped = world.costing(card, 1440).await.remove(0);
        assert_eq!(tipped.duplicate_candidates, [third]);
        world.land(&[LATER], card).await;
        let all = world.purchases(card).await;
        let later = all.iter().find(|one| one.posted_on == date(2026, 12, 1));
        world.merge(first, later.unwrap().id).await;

        let ledger = &world.server.ledger;
        let refused = ledger.merge(&world.alice, second, tipped.id, false).await;
        assert!(
            matches!(refused, Err(LedgerError::Invalid(_))),
            "one is lost"
        );
        let (kept, gone) = if turned {
            (tipped.id, third)
        } else {
            (third, tipped.id)
        };
        world.merge(kept, gone).await;
        assert_eq!(world.spent(card).await, 1200 + 1200 + 1440);
    }
}

/// Of two of 12.00 the first became 14.40, so a file with 12.00 and 13.20 is about the second. Then
/// the first becomes 15.00, and 14.40 is taken out of it again. That file is still about the
/// second: merged with 13.20, a purchase of 12.00 would be lost.
#[tokio::test]
async fn an_unmerge_moves_no_proof_to_a_twin() {
    let mut failed = Vec::new();
    for turned in [false, true] {
        let world = world().await;
        let card = world.card(&[STORE, STORE]).await;
        let twins = world.costing(card, 1200).await;
        let (first, second) = (twins[0].id, twins[1].id);
        world.land(&[TIPPED], card).await;
        let tipped = world.costing(card, 1440).await.remove(0);
        world.merge(first, tipped.id).await;
        world.land(&[STORE, MORE], card).await;
        let more = world.costing(card, 1320).await[0].id;
        world.land(&[LAST], card).await;
        let last = world.costing(card, 1500).await[0].id;
        world.merge(first, last).await;
        let ledger = &world.server.ledger;
        let line = tipped.sources[0].id;
        let parted = ledger.unmerge(&world.alice, first, line, None).await;
        parted.unwrap();
        assert_eq!(world.one(first).await.amount_minor, -1500);

        let (kept, gone) = if turned {
            (more, second)
        } else {
            (second, more)
        };
        let refused = ledger.merge(&world.alice, kept, gone, false).await;
        let all_there = world.spent(card).await == 1500 + 1440 + 1200 + 1320;
        if !matches!(refused, Err(LedgerError::Invalid(_))) || !all_there {
            failed.push(if turned { "turned" } else { "as asked" });
        }
    }
    assert!(failed.is_empty(), "one is lost: {failed:?}");
}

/// A file listed one of two of 12.00, which became 14.40 since. The same file again is still about
/// that one: before the tap and after it, coffer says the same of it.
#[tokio::test]
async fn the_preview_of_a_file_shared_again_says_what_its_receipt_does() {
    let world = world().await;
    let card = world.card(&[STORE, STORE]).await;
    let listed = [STORE, COFFEE];
    world.land(&listed, card).await;
    let twins = world.costing(card, 1200).await;
    let its_line = |one: &&TransactionRecord| {
        let id = &one.sources[0].provider_txn_id;
        id.as_str().ends_with(":1")
    };
    let first = twins.iter().find(its_line).unwrap().id;
    world.land(&[TIPPED], card).await;
    let tipped = world.costing(card, 1440).await[0].id;
    world.merge(first, tipped).await;

    let into = Target::Account(card);
    let preview = world.preview(&file(&listed), Some(&into)).await.unwrap();
    let again = world.land(&listed, card).await;
    assert!(again.known);
    assert_eq!(again.receipt.listed_as_before, [first]);
    assert_eq!(preview.listed_as_before, [first]);
    assert_eq!((preview.to_add, preview.already_there), (0, 2));
}

/// Two of 12.00, then a file with one of them and 14.40: coffer asks whether that is the second.
/// The first is corrected, and so is 14.40. The file of before answers nothing by that.
#[tokio::test]
async fn a_correction_of_a_twin_answers_no_question_of_the_other() {
    let world = world().await;
    let card = world.card(&[STORE, STORE]).await;
    let twins = world.costing(card, 1200).await;
    let (first, second) = (twins[0].id, twins[1].id);
    world.land(&[STORE, TIPPED], card).await;
    let tipped = world.costing(card, 1440).await.remove(0);
    assert_eq!(tipped.duplicate_candidates, [second]);
    world.land(&[LATER], card).await;
    let all = world.purchases(card).await;
    let later = all.iter().find(|one| one.posted_on == date(2026, 12, 1));
    world.merge(first, later.unwrap().id).await;

    world.land(&[LAST], card).await;
    let last = world.costing(card, 1500).await[0].id;
    world.merge(tipped.id, last).await;

    let asked = world.one(tipped.id).await.duplicate_candidates;
    assert!(asked.contains(&second), "a merge answers another question");
}

/// 12.00 became 14.40, and then a file lists 12.00 and 13.20: that 12.00 may be another purchase,
/// so whether 14.40 became 13.20 stays asked. Another correction of 14.40 doesn't answer it.
#[tokio::test]
async fn a_merge_ends_no_question_by_a_line_of_before() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let store = world.purchases(card).await[0].id;
    world.land(&[TIPPED], card).await;
    let tipped = world.costing(card, 1440).await[0].id;
    world.merge(store, tipped).await;
    world.land(&[STORE, MORE], card).await;
    let more = world.costing(card, 1320).await[0].id;
    let asks = async || {
        let (one, other) = (world.one(store).await, world.one(more).await);
        one.duplicate_candidates.contains(&more) || other.duplicate_candidates.contains(&store)
    };
    assert!(asks().await);

    world.land(&[LAST], card).await;
    let last = world.costing(card, 1500).await[0].id;
    world.merge(store, last).await;
    assert!(asks().await, "a merge answers another question");
}

/// 12.00 and 14.40 came in two files, then one with 12.00 and 13.20. Once the first two are
/// merged, that file lists the merged one as it was, so it can't be merged with 13.20 and stays
/// asked about. The file names it, and without the line of before the two can be merged.
#[tokio::test]
async fn once_a_line_of_before_is_taken_out_the_rest_can_be_merged() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let store = world.purchases(card).await.remove(0);
    world.land(&[TIPPED], card).await;
    let tipped = world.costing(card, 1440).await[0].id;
    world.land(&[STORE, MORE], card).await;
    let more = world.costing(card, 1320).await[0].id;
    world.merge(store.id, tipped).await;
    let asked = world.one(more).await.duplicate_candidates;
    assert_eq!(asked, [store.id]);
    let ledger = &world.server.ledger;
    for (kept, gone) in [(store.id, more), (more, store.id)] {
        let refused = ledger.merge(&world.alice, kept, gone, false).await;
        assert!(
            matches!(refused, Err(LedgerError::Invalid(why)) if why.contains(TAKE_APART)),
            "one is lost, or the refusal doesn't say how to go on"
        );
    }

    let told = world.land(&[STORE, MORE], card).await;
    assert!(told.known);
    assert_eq!(told.receipt.listed_as_before, [store.id]);
    let line = store.sources[0].id;
    let parted = ledger.unmerge(&world.alice, store.id, line, None).await;
    parted.unwrap();
    world.merge(store.id, more).await;
    assert_eq!(world.spent(card).await, 1200 + 1320);
}

/// Of two of 12.00 the first became 14.40, which may be 13.20 too. A file lists 12.00, which only
/// the second shows, and 13.20: nothing is left to check of the two it lists.
#[tokio::test]
async fn a_receipt_counts_what_is_to_check_of_the_twin_it_lists() {
    let world = world().await;
    let card = world.card(&[MORE]).await;
    world.land(&[STORE, STORE], card).await;
    let twins = world.costing(card, 1200).await;
    let (first, second) = (twins[0].id, twins[1].id);
    world.land(&[TIPPED], card).await;
    let tipped = world.costing(card, 1440).await[0].id;
    world.merge(first, tipped).await;

    let done = world.land(&[STORE, MORE], card).await.receipt;
    assert_eq!(world.one(second).await.flags, []);
    assert_eq!(
        world.one(first).await.flags,
        [TransactionFlag::PossibleDuplicate]
    );
    assert_eq!(done.to_check, 0);
}

/// The most lines a file may have all ask about one purchase, which is then merged with a
/// correction from another file. A merge holds the write lock, so it reads what files prove once
/// for them all, and it ends none of their questions.
#[tokio::test]
async fn a_merge_keeps_the_questions_of_the_most_lines() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let store = world.purchases(card).await[0].id;
    let line = |i: i64| {
        let (whole, part) = ((2_000 + i) / 100, (2_000 + i) % 100);
        format!("2026-11-29,2026-11-30,ACME STORE,Acme,Bought,{whole}.{part:02},Ada")
    };
    let rows: Vec<String> = (0..4_999).map(line).collect();
    let mut rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    rows.push(COFFEE);
    let done = world.land(&rows, card).await.receipt;
    assert_eq!(done.to_check, 4_999);
    world.land(&[TIPPED], card).await;
    let tipped = world.costing(card, 1440).await[0].id;

    world.merge(store, tipped).await;

    let mut tx = world.server.store.begin_read().await.unwrap();
    let asking = tx.listed_as_candidate(store).await.unwrap();
    assert_eq!(asking.len(), 4_999);
}
