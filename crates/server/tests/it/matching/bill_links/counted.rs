//! The links a commit makes are part of the change it counts for the phone app (app API design
//! §4.3): made with the write, they move the household's number once, and never without it.

use coffer_store::{Quiet, Store};

use super::*;

impl Rent {
    fn store(&self) -> &Store {
        &self.world.server.store
    }

    async fn number(&self) -> i64 {
        self.store().household_changes().await.unwrap().number
    }

    /// Leaves a payment noted and unmatched, as a database that couldn't write its link does.
    async fn left_noted(&self) {
        self.no_links().await;
        self.type_in("2026-11-06", 1_000).await;
        self.alter("DROP TRIGGER no_audit").await;
        assert_eq!(self.links().await, []);
    }

    pub(super) async fn look_again(&self) {
        coffer_server::bills::look_again(self.store())
            .await
            .unwrap();
    }

    async fn no_links(&self) {
        self.alter(
            "CREATE TRIGGER no_audit BEFORE INSERT ON audit_events \
             WHEN NEW.action = 'bill.link' \
             BEGIN SELECT RAISE(ABORT, 'injected database fault'); END",
        )
        .await;
    }

    pub(super) async fn alter(&self, sql: &'static str) {
        self.store()
            .execute_unchecked_for_tests(sql, "")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_payment_that_gets_linked_moves_the_number_once() {
    let rent = rent().await;
    rent.confirm_name().await;
    let paid = rent.type_in("2026-11-06", 900).await;
    assert_eq!(rent.links().await, []);
    let before = rent.number().await;

    rent.hand_to_bank(paid).await;

    assert_eq!(rent.links().await, one("2026-11-05", 900, "name"));
    assert_eq!(rent.number().await, before + 1);
}

#[tokio::test]
async fn a_write_whose_matching_fails_is_kept_and_counted() {
    let rent = rent().await;
    rent.confirm_name().await;
    let paid = rent.type_in("2026-11-06", 900).await;
    rent.no_links().await;
    let before = rent.number().await;

    rent.hand_to_bank(paid).await;

    assert_eq!(rent.links().await, []);
    let kept = rent.store().get_transaction(paid).await.unwrap();
    assert_eq!(kept.origin, TransactionOrigin::Imported);
    assert_eq!(rent.number().await, before + 1);
}

/// The transaction itself writes nothing: only the matching does.
#[tokio::test]
async fn a_link_is_counted_when_nothing_else_was_written() {
    let rent = rent().await;
    rent.left_noted().await;
    let before = rent.number().await;

    let tx = rent.store().begin().await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
    assert_eq!(rent.number().await, before + 1);
}

/// The job looks every few minutes for as long as the payment waits. Counted, each look would have
/// the app load everything again for nothing.
#[tokio::test]
async fn a_look_that_changes_nothing_is_not_counted_and_the_one_that_links_is() {
    let rent = rent().await;
    rent.confirm_name().await;
    let day = date(2026, 11, 17);
    rent.insert(rent.checking, day, -1_000, "Purchase").await;
    let before = rent.number().await;

    for _ in 0..2 {
        rent.look_again().await;
        assert_eq!(rent.links().await, []);
        assert_eq!(rent.number().await, before);
    }
    assert!(rent.store().bills_wait().await.unwrap());

    let two_days = jiff::SignedDuration::from_hours(48);
    rent.world.server.clock.advance(two_days);
    rent.look_again().await;
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "name"));
    assert_eq!(rent.number().await, before + 1);
    assert!(!rent.store().bills_wait().await.unwrap());
}

/// What still can't be read is noted once, with since when, and stays as it is after that.
#[tokio::test]
async fn a_look_at_what_still_fails_is_not_counted() {
    let rent = rent().await;
    let day = date(2026, 11, 6);
    let paid = rent.insert(rent.checking, day, -900, "Purchase").await;
    let broken = "UPDATE transactions SET currency = '???' WHERE id = ?";
    rent.plant(broken, &paid.to_string()).await;
    rent.confirm_name().await;
    rent.look_again().await;
    assert!(rent.store().bills_wait().await.unwrap());
    let before = rent.number().await;

    let minutes = jiff::SignedDuration::from_mins(5);
    rent.world.server.clock.advance(minutes);
    rent.look_again().await;

    assert!(rent.store().bills_wait().await.unwrap());
    assert_eq!(rent.number().await, before);
}

/// A commit that isn't counted, or that only read, makes no link: nobody would hear of it.
#[tokio::test]
async fn no_link_is_made_without_being_counted() {
    let rent = rent().await;
    rent.left_noted().await;
    let before = rent.number().await;

    let quiet = rent.store().begin().await.unwrap();
    quiet.commit_quietly(Quiet::LastUse).await.unwrap();
    let read = rent.store().begin_read().await.unwrap();
    read.commit().await.unwrap();

    assert_eq!(rent.links().await, []);
    assert_eq!(rent.number().await, before);

    coffer_server::bills::look_again(rent.store())
        .await
        .unwrap();
    assert_eq!(rent.links().await, one("2026-11-05", 1_000, "exact"));
    assert_eq!(rent.number().await, before + 1);
}
