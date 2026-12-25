//! What is noted of the questions that a merge ended and nobody answered: how long it is kept, and
//! that it is enough to ask them again when nothing else tells of them any more.

use coffer_domain::ids::{AccountId, TransactionId};
use jiff::civil::date;

use super::super::{COFFEE, STORE, World, world};
use super::{BAKERY, costing};

pub(super) const CAFE: &str = "2026-11-24,2026-11-25,CAFE,,Bought,4.00,Ada";
pub(super) const KIOSK: &str = "2026-11-22,2026-11-23,KIOSK,,Bought,2.00,Ada";

impl World {
    /// Whether any question is written down.
    pub(super) async fn has_notes(&self) -> bool {
        let all = "UPDATE noted_questions SET side = side WHERE ? = ''";
        let store = &self.server.store;
        store.execute_unchecked_for_tests(all, "").await.unwrap() > 0
    }

    /// 12.00 and 14.40, asked about as one, until 12.00 is merged with a café's 4.00 that a file
    /// lists beside 14.40.
    async fn ended(&self) -> (AccountId, [TransactionId; 2]) {
        let account = self.card(&[STORE]).await;
        self.land(&[&costing("14.40"), CAFE], account).await;
        let twelve = self.only(account, 1_200).await;
        let fourteen = self.only(account, 1_440).await;
        assert!(self.asks(twelve, fourteen).await && !self.has_notes().await);
        let cafe = self.only(account, 400).await;
        self.merge(twelve, cafe).await;
        assert!(!self.asks(twelve, fourteen).await, "one file lists both");
        assert!(self.has_notes().await);
        (account, [twelve, fourteen])
    }
}

/// The only file with a reason to list 12.00 beside its 14.40, which cleared a day later, is
/// undone, while the café's 4.00 is merged into 12.00 or before. Nothing that is left tells why
/// coffer asked, and still nobody has answered.
#[tokio::test]
async fn a_question_is_asked_again_though_the_file_that_gave_the_reason_is_undone() {
    let later = costing("14.40").replace("2026-11-30", "2026-12-01");
    let cafe = CAFE.replace("2026-11-25", "2026-12-01");
    for undone_first in [true, false] {
        let world = world().await;
        let account = world.card(&[STORE]).await;
        let kiosk = KIOSK.replace("2026-11-23", "2026-11-30");
        let reason = world.land(&[&kiosk, &later], account).await.receipt.id;
        world.land(&[&later, &cafe], account).await;
        let twelve = world.only(account, 1_200).await;
        let fourteen = world.only(account, 1_440).await;
        let passes = world.only(account, 400).await;
        if undone_first {
            world.undo(reason).await;
        }
        assert!(world.asks(twelve, fourteen).await, "{undone_first}: before");

        world.merge(twelve, passes).await;
        assert!(!world.asks(twelve, fourteen).await, "one file lists both");
        if !undone_first {
            world.undo(reason).await;
        }
        world.apart(twelve, 400).await;

        assert!(world.asks(twelve, fourteen).await, "{undone_first}: lost");
        assert!(!world.has_notes().await, "{undone_first}: it is open");
    }
}

/// Two lines merged on top of each other into 12.00, each listed beside 14.40 by a file, and taken
/// out in either order.
#[tokio::test]
async fn a_question_comes_back_with_the_last_of_two_wrong_merges() {
    for order in [[400, 200], [200, 400]] {
        let world = world().await;
        let (account, [twelve, fourteen]) = world.ended().await;
        world.land(&[&costing("14.40"), KIOSK], account).await;
        let kiosk = world.only(account, 200).await;
        world.merge(twelve, kiosk).await;

        world.apart(twelve, order[0]).await;
        world.apart(twelve, order[1]).await;

        assert_eq!(world.one(twelve).await.sources.len(), 1);
        assert!(world.asks(twelve, fourteen).await, "{order:?}: lost");
        assert!(!world.has_notes().await, "{order:?}: it is open");
    }
}

/// The same, but the line of 12.00 is what is taken out, so the question goes with it.
#[tokio::test]
async fn a_question_that_a_merge_ended_goes_with_the_line_it_is_about() {
    let world = world().await;
    let (_, [kept, fourteen]) = world.ended().await;
    let twelve = world.apart(kept, 1_200).await;
    assert!(world.asks(twelve, fourteen).await);
    assert!(!world.asks(kept, fourteen).await, "one file lists both");
    assert!(!world.has_notes().await);
}

/// Nothing is kept of a question once either side is deleted for good.
#[tokio::test]
async fn nothing_is_noted_of_what_is_gone() {
    for gone in ["one entered by hand", "the other"] {
        let world = world().await;
        let account = world.card(&[COFFEE]).await;
        let one = if gone == "one entered by hand" {
            world.enter(account, date(2026, 11, 30), -1_440).await
        } else {
            world.land(&[STORE], account).await;
            world.only(account, 1_200).await
        };
        let fourteen = world.land(&[&costing("14.40")], account).await.receipt.id;
        let bakery = world.land(&[BAKERY, &costing("14.40")], account).await;
        let all = world.costing(account, 1_440).await;
        let other = all.iter().find(|each| each.id != one).unwrap().id;
        assert!(world.asks(one, other).await);
        let passes = world.only(account, 3_000).await;
        world.merge(one, passes).await;
        assert!(world.has_notes().await, "{gone}: noted");

        world.undo(bakery.receipt.id).await;
        if gone == "the other" {
            world.undo(fourteen).await;
        } else {
            assert!(world.asks(one, other).await, "it is the person's again");
            let ledger = &world.server.ledger;
            ledger.delete_transaction(&world.alice, one).await.unwrap();
        }
        assert!(!world.has_notes().await, "{gone}");
    }
}

/// Open while a bakery's line passes through 12.00, a question is written down. Whoever answers it
/// then, by telling the two apart or by merging them, leaves nothing of it.
#[tokio::test]
async fn an_answer_ends_a_question_that_is_open_and_noted() {
    for merges in [false, true] {
        let world = world().await;
        let account = world.card(&[STORE]).await;
        world.land(&[&costing("14.40")], account).await;
        world.land(&[BAKERY], account).await;
        let twelve = world.only(account, 1_200).await;
        let fourteen = world.only(account, 1_440).await;
        let bakery = world.only(account, 3_000).await;
        world.merge(twelve, bakery).await;
        assert!(world.asks(twelve, fourteen).await, "nothing ended it");
        assert!(world.has_notes().await, "{merges}: not written down");

        if merges {
            world.merge(twelve, fourteen).await;
        } else {
            world.dismiss_with(twelve, fourteen).await;
        }

        assert!(!world.has_notes().await, "{merges}: a person answered it");
    }
}

/// Asked again by a file and answered, it isn't asked once more, and nothing is kept of it.
#[tokio::test]
async fn an_answer_ends_what_was_noted() {
    let world = world().await;
    let (_, [twelve, fourteen]) = world.ended().await;
    world.apart(twelve, 400).await;
    world.dismiss_with(twelve, fourteen).await;
    let account = world.one(twelve).await.account;
    let cafe = world.only(account, 400).await;
    world.merge(twelve, cafe).await;
    assert!(!world.has_notes().await, "a person answered it");
    world.apart(twelve, 400).await;
    assert!(!world.asks(twelve, fourteen).await);
    assert!(!world.has_notes().await);
}
