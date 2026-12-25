//! A merged purchase keeps the records of what it showed before. A line equal to one of those is
//! another purchase's as soon as one shows it, and if none does, coffer says so rather than
//! swallowing what may be a second purchase.

use coffer_domain::ids::{AccountId, TransactionId};
use jiff::civil::date;

use super::super::{COFFEE, STORE, World, world};
use super::note;

/// `STORE`, cleared a day later.
const LATER: &str = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,12.00,Ada";
/// The same with a tip.
const TIPPED: &str = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,14.40,Ada";

impl World {
    /// Lands `line`, which may be a correction of `purchase`, and merges the two.
    async fn correct(&self, account: AccountId, purchase: TransactionId, line: &str) {
        let before = self.purchases(account).await;
        let done = self.land(&[line], account).await.receipt;
        assert_eq!((done.new, done.to_check), (1, 1));
        let mut after = self.purchases(account).await;
        after.retain(|one| before.iter().all(|old| old.id != one.id));
        self.merge(purchase, after[0].id).await;
    }

    /// Takes the line of `STORE` out of `purchase`.
    async fn part_store(&self, purchase: TransactionId) {
        let mut records = self.one(purchase).await.sources.into_iter();
        let record = records.find(|one| one.fields.posted_on == date(2026, 11, 30));
        self.part(purchase, record.unwrap().id).await;
    }
}

/// Two equal purchases, of which the first was merged with its correction. The other one still
/// says what both said.
#[tokio::test]
async fn a_line_stands_for_the_purchase_that_shows_it() {
    let world = world().await;
    let card = world.card(&[STORE, STORE]).await;
    let both = world.costing(card, 1200).await;
    let (first, second) = (both[0].id, both[1].id);
    world.note(first, "for the kitchen").await;
    world.correct(card, first, LATER).await;

    // Each is there once: neither is two.
    let done = world.land(&[STORE, LATER], card).await.receipt;
    assert_eq!((done.new, done.already_there), (0, 2));
    assert_eq!(done.merged_but_two, []);
    assert_eq!(done.listed_as_before, []);

    // The next correction can only be the first one's: the file still lists the second.
    let done = world.land(&[STORE, TIPPED], card).await.receipt;
    assert_eq!((done.new, done.already_there, done.to_check), (1, 1, 1));
    let new = world.costing(card, 1440).await.remove(0);
    assert_eq!(new.duplicate_candidates, [first]);

    // The file lists the line the first one had, but the second one is that now.
    world.merge(first, new.id).await;
    let (first, second) = (world.one(first).await, world.one(second).await);
    assert_eq!((first.amount_minor, second.amount_minor), (-1440, -1200));
    let notes = (note(&first), note(&second));
    assert_eq!(notes, (Some("for the kitchen"), None));
    let again = world.land(&[STORE, TIPPED], card).await;
    assert!(again.known);
    assert_eq!(again.receipt.merged_but_two, []);
}

/// 12.00 cleared on 30 November became 12.00 cleared on 1 December, and then another purchase of
/// 12.00 clears on 30 November. An older file would say the same, so coffer can't add it.
#[tokio::test]
async fn an_equal_purchase_after_a_correction_is_told() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let store = world.purchases(card).await[0].id;
    world.correct(card, store, LATER).await;

    let done = world.land(&[STORE, COFFEE], card).await.receipt;
    assert_eq!((done.new, done.already_there), (1, 1));
    assert_eq!(done.listed_as_before, [store]);
    assert_eq!(done.merged_but_two, []);

    // The person knows of two, and parts them.
    world.part_store(store).await;
    assert_eq!(world.spent(card).await, 2400 + 450);
    let again = world.land(&[STORE, COFFEE], card).await;
    assert!(again.known);
    assert_eq!(again.receipt.listed_as_before, []);
}

/// The purchase was corrected twice, and the file lists the second correction beside a line equal
/// to what the purchase said at first.
#[tokio::test]
async fn a_correction_beside_an_equal_purchase_is_to_be_checked() {
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let store = world.purchases(card).await[0].id;
    world.correct(card, store, LATER).await;

    let done = world.land(&[STORE, TIPPED], card).await.receipt;
    assert_eq!((done.new, done.already_there, done.to_check), (1, 1, 1));
    assert_eq!(done.listed_as_before, [store]);

    world.part_store(store).await;
    let new = world.costing(card, 1440).await[0].id;
    world.merge(store, new).await;
    assert_eq!(world.one(store).await.amount_minor, -1440);
    assert_eq!(world.spent(card).await, 1440 + 1200);
}
