//! A purchase keeps the records of what it showed before. A line equal to one of those is
//! another purchase's as soon as one shows it, and if none does, coffer says so rather than
//! swallowing what may be a second purchase.

use coffer_domain::ids::{SourceRecordId, TransactionId};
use coffer_server::sync::statements::ChangedLines;
use jiff::civil::{Date, date};

use super::super::{COFFEE, STORE, World, counts, world};
use super::note;

/// `STORE`, cleared a day later.
const LATER: &str = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,12.00,Ada";
/// The same with a tip.
const TIPPED: &str = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,14.40,Ada";

const AT_ONCE: Date = date(2026, 11, 30);

impl World {
    /// The record of `purchase` that cleared `on`.
    async fn cleared(&self, purchase: TransactionId, on: Date) -> SourceRecordId {
        let records = self.one(purchase).await.sources;
        let mut records = records.into_iter();
        records.find(|one| one.fields.posted_on == on).unwrap().id
    }
}

/// Two equal purchases, of which the first was corrected and took its correction. The other one
/// still says what both said.
async fn corrected(world: &World) -> (coffer_domain::ids::AccountId, TransactionId, TransactionId) {
    let card = world.card(&[STORE, STORE]).await;
    let both = world.costing(card, 1200).await;
    let (first, second) = (both[0].id, both[1].id);
    world.note(first, "for the kitchen").await;
    let (_, done) = world.land(&[LATER], card, None).await;
    assert_eq!((done.receipt.new, done.receipt.to_check), (1, 1));
    let mut all = world.costing(card, 1200).await;
    all.retain(|one| one.id != first && one.id != second);
    let ledger = &world.server.ledger;
    let merged = ledger.merge(&world.alice, first, all[0].id, false).await;
    merged.unwrap();
    (card, first, second)
}

/// Any random sequence that gets here has its list say one purchase is two, or asks about the
/// wrong one of them.
#[tokio::test]
async fn a_line_stands_for_the_purchase_that_shows_it() {
    let world = world().await;
    let (card, first, second) = corrected(&world).await;

    // Each is there once: neither is two.
    let (offered, done) = world.land(&[STORE, LATER], card, None).await;
    assert_eq!((offered, counts(&done)), (0, [0, 0, 2, 0]));
    assert_eq!(done.receipt.merged_but_two, []);
    assert_eq!(done.receipt.listed_as_before, []);

    // The next correction can only be the first one's.
    let replace = Some(ChangedLines::Replace);
    let (offered, done) = world.land(&[STORE, TIPPED], card, replace).await;
    assert_eq!((offered, counts(&done)), (1, [0, 1, 1, 0]));
    let (first, second) = (world.one(first).await, world.one(second).await);
    assert_eq!((first.amount_minor, second.amount_minor), (-1440, -1200));
    assert_eq!(
        (note(&first), note(&second)),
        (Some("for the kitchen"), None)
    );
    assert_eq!(world.spent(card).await, 1440 + 1200);
}

#[tokio::test]
async fn a_correction_kept_beside_its_purchase_can_be_merged_later() {
    let world = world().await;
    let (card, first, _) = corrected(&world).await;
    let keep = Some(ChangedLines::KeepBoth);
    let (offered, _) = world.land(&[STORE, TIPPED], card, keep).await;
    assert_eq!(offered, 1);

    // The file lists the line the first one had, but the second one is that now.
    let new = world.costing(card, 1440).await[0].id;
    let ledger = &world.server.ledger;
    let merged = ledger.merge(&world.alice, first, new, false).await;
    merged.unwrap();
    assert_eq!(world.spent(card).await, 1440 + 1200);
    let (_, again) = world.land(&[STORE, TIPPED], card, None).await;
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
    let replace = Some(ChangedLines::Replace);
    let (offered, done) = world.land(&[LATER], card, replace).await;
    assert_eq!((offered, done.receipt.replaced), (1, 1));
    assert_eq!(done.receipt.listed_as_before, []);

    let (_, done) = world.land(&[STORE, COFFEE], card, None).await;
    assert_eq!(counts(&done), [1, 0, 1, 0]);
    assert_eq!(done.receipt.listed_as_before, [store]);
    assert_eq!(done.receipt.merged_but_two, []);

    // The person knows of two, and parts them.
    let ledger = &world.server.ledger;
    let record = world.cleared(store, AT_ONCE).await;
    let parted = ledger.unmerge(&world.alice, store, record, None).await;
    parted.unwrap();
    assert_eq!(world.spent(card).await, 2400 + 450);
    let (_, again) = world.land(&[STORE, COFFEE], card, None).await;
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
    let replace = Some(ChangedLines::Replace);
    world.land(&[LATER], card, replace).await;

    let (offered, done) = world.land(&[STORE, TIPPED], card, None).await;
    assert_eq!((offered, counts(&done)), (0, [1, 0, 1, 0]));
    assert_eq!(done.receipt.to_check, 1);
    assert_eq!(done.receipt.listed_as_before, [store]);

    let ledger = &world.server.ledger;
    let record = world.cleared(store, AT_ONCE).await;
    let parted = ledger.unmerge(&world.alice, store, record, None).await;
    parted.unwrap();
    let new = world.costing(card, 1440).await[0].id;
    let merged = ledger.merge(&world.alice, store, new, false).await;
    merged.unwrap();
    assert_eq!(world.one(store).await.amount_minor, -1440);
    assert_eq!(world.spent(card).await, 1440 + 1200);
}
