//! What one file proves: two purchases it lists are two (§5.1). The preview, the receipt, the
//! refusal of a merge and the list of possible duplicates all go by the same purchases.

use coffer_domain::transactions::TransactionFlag;
use coffer_server::ledger::LedgerError;

use super::{COFFEE, STORE, world};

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
