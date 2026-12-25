//! Several merges on one purchase, or one on each side of a question, taken apart one by one: each
//! question that nobody answered is there again, about the two that it was about.

use super::super::{STORE, world};
use super::noted::{CAFE, KIOSK};
use super::{BAKERY, costing};

/// 12.00 and 14.40 may each be any of nine later lines. Merged, they share nine questions, and
/// taken apart each has its own nine: only what coffer guesses anew stops at eight.
#[tokio::test]
async fn questions_that_a_merge_made_one_are_two_again() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    world.land(&[&costing("14.40")], account).await;
    let sixteen = costing("16.00");
    world.land(&[sixteen.as_str(); 9], account).await;
    let twelve = world.only(account, 1_200).await;
    let fourteen = world.only(account, 1_440).await;
    for one in [twelve, fourteen] {
        assert_eq!(world.many_asked(account, one).await, 9 + 1, "before");
    }

    world.merge(twelve, fourteen).await;
    assert_eq!(world.many_asked(account, twelve).await, 9, "merged");
    let fourteen = world.apart(twelve, 1_440).await;

    for one in [twelve, fourteen] {
        assert_eq!(
            world.many_asked(account, one).await,
            9,
            "a question is gone"
        );
    }
    assert!(!world.has_notes().await, "all are open");
}

/// Whether 12.00 is 14.40 is asked, for a file that is undone since. A bakery's line and then a
/// café's pass through 12.00, and a file lists the café's beside 14.40: once the bakery's leaves
/// first, 12.00 shows the café's, which hides the question until that leaves too.
#[tokio::test]
async fn a_question_that_an_unmerge_hides_is_asked_again() {
    let later = costing("14.40").replace("2026-11-30", "2026-12-01");
    let cafe = CAFE.replace("2026-11-25", "2026-12-01");
    let kiosk = KIOSK.replace("2026-11-23", "2026-11-30");
    let world = world().await;
    let account = world.card(&[STORE]).await;
    let reason = world.land(&[&kiosk, &later], account).await.receipt.id;
    world.land(&[&later, &cafe], account).await;
    let twelve = world.only(account, 1_200).await;
    let fourteen = world.only(account, 1_440).await;
    world.undo(reason).await;
    world.land(&[BAKERY], account).await;
    let bakery = world.only(account, 3_000).await;
    let cafe = world.only(account, 400).await;
    world.merge(twelve, bakery).await;
    world.merge(twelve, cafe).await;
    assert!(world.asks(twelve, fourteen).await, "it shows the bakery's");

    world.apart(twelve, 3_000).await;
    assert!(!world.asks(twelve, fourteen).await, "one file lists both");
    world.apart(twelve, 400).await;

    assert!(world.asks(twelve, fourteen).await, "nobody answered it");
    assert!(!world.has_notes().await, "it is open");
}

/// One file lists 12.00 and a café's line. The 12.00 is merged into a bakery's purchase and the
/// café's into 14.40, which may be the 12.00. Taken out of the bakery's, the 12.00 can't be merged
/// with what holds the café's, so there is nothing to ask until that line leaves too.
#[tokio::test]
async fn a_question_moves_only_to_one_that_may_be_merged() {
    let world = world().await;
    let account = world.card(&[BAKERY]).await;
    world.land(&[STORE, CAFE], account).await;
    let bakery = world.only(account, 3_000).await;
    let twelve = world.only(account, 1_200).await;
    let cafe = world.only(account, 400).await;
    world.merge(bakery, twelve).await;
    world.land(&[&costing("14.40")], account).await;
    let fourteen = world.only(account, 1_440).await;
    assert!(world.asks(bakery, fourteen).await, "before");
    world.merge(fourteen, cafe).await;
    assert!(world.asks(bakery, fourteen).await, "merged");

    let twelve = world.apart(bakery, 1_200).await;
    assert!(!world.asks(twelve, fourteen).await, "a merge is refused");
    assert!(!world.asks(bakery, fourteen).await, "it was never about it");
    world.apart(fourteen, 400).await;

    assert!(world.asks(twelve, fourteen).await, "nobody answered it");
    assert!(!world.asks(bakery, fourteen).await, "it was never about it");
}
