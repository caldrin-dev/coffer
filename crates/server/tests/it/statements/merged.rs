//! Purchases that a file shows are two though someone merged them (§5.1), those a person entered
//! by hand, and a file that looks like another card's.

use coffer_server::sync::statements::Target;
use jiff::civil::date;

use super::{COFFEE, STORE, file, new_card, world};

/// A café and a bakery of the same amount, in a file each.
const CAFE: &str = "2026-11-28,2026-11-29,CAFE,,Bought,12.00,Ada";
const BAKERY: &str = "2026-11-30,2026-12-01,BAKERY,,Bought,12.00,Ada";

#[tokio::test]
async fn a_file_that_lists_both_says_a_merge_was_wrong() {
    let world = world().await;
    let account = world.card(&[CAFE]).await;
    let card = Target::Account(account);
    world.import(&file(&[BAKERY]), &card).await;
    let two = world.purchases(account).await;
    let (cafe, bakery) = (two[0].id, two[1].id);
    world.merge(cafe, bakery).await;
    assert_eq!(world.spent(account).await, 1200);

    let both = file(&[CAFE, BAKERY]);
    let preview = world.preview(&both, Some(&card)).await.unwrap();
    assert_eq!((preview.to_add, preview.merged_but_two), (0, vec![cafe]));
    let done = world.import(&both, &card).await;
    assert_eq!(done.receipt.merged_but_two, [cafe]);

    let merged = world.purchases(account).await;
    let mut records = merged[0].sources.iter();
    let record = records.find(|one| one.fields.posted_on == date(2026, 12, 1));
    let record = record.unwrap().id;
    let ledger = &world.server.ledger;
    let parted = ledger.unmerge(&world.alice, cafe, record, None).await;
    let parted = parted.unwrap().id;
    assert_eq!(world.spent(account).await, 2400);
    let again = world.import(&both, &card).await;
    assert!(again.known && again.receipt.merged_but_two.is_empty());

    // One import lists both: they can't be merged again.
    let refused = ledger.merge(&world.alice, cafe, parted, false).await;
    assert!(refused.is_err());
    assert_eq!(world.spent(account).await, 2400);
}

#[tokio::test]
async fn a_purchase_entered_by_hand_is_asked_about() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    let entered = world.enter(account, date(2026, 11, 30), -1200).await;
    let done = world.import(&file(&[STORE]), &card).await.receipt;
    assert_eq!((done.new, done.to_check), (1, 1));
    let line = world.purchases(account).await[1].id;
    world.merge(entered, line).await;
    let again = world.import(&file(&[STORE, COFFEE]), &card).await.receipt;
    assert_eq!((again.new, again.already_there, again.to_check), (0, 2, 0));

    // Entered after its line landed, it is asked about there and then.
    let world = self::world().await;
    let account = world.card(&[COFFEE, STORE]).await;
    let line = world.purchases(account).await[1].id;
    let entered = world.enter(account, date(2026, 11, 30), -1200).await;
    let asked = world.one(entered).await;
    assert_eq!(asked.duplicate_candidates, [line]);
    assert!(asked.entered_by_hand);
}

#[tokio::test]
async fn a_file_of_another_card_is_hinted_at() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    let other = file(&["2026-11-20,2026-11-30,TAXI,,Bought,80.00,Bea"]);
    let hinted = world.preview(&other, None).await.unwrap();
    assert_eq!(
        (hinted.account, hinted.looks_like_another),
        (Some(account), true)
    );
    let new = world.preview(&other, Some(&new_card())).await.unwrap();
    assert!(!new.looks_like_another);
}
