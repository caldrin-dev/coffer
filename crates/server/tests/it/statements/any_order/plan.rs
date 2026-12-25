//! The household's few bills, which its cards' purchases may pay.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};
use coffer_domain::transactions::TransactionFlag;

use super::super::kept::category;
use super::super::{World, world};

/// A link: its payment, the bill's item, what it pays and on what basis.
type Link = (TransactionId, PlannedItemId, i64, &'static str);

/// What each bill is owed.
pub(super) type Owed = BTreeMap<PlannedItemId, i64>;

/// Bills of amounts that the cards' purchases often have: two paid by the amount alone and one by
/// its name, all due in the days of the files.
pub(super) async fn owe(world: &World, category: CategoryId) -> Owed {
    let mut owed = Owed::new();
    for (minor_units, name) in [(1_200, None), (1_320, None), (1_500, Some("bakery"))] {
        let item = world.owe(category, minor_units, name).await;
        owed.insert(item, minor_units);
    }
    owed
}

pub(super) async fn links(world: &World) -> BTreeSet<Link> {
    let stored = world.server.store.bill_records().await.unwrap();
    let links = stored.payments.iter();
    links
        .map(|one| {
            let basis = one.made_by.basis().as_str();
            (one.transaction, one.bill.item, one.amount_minor, basis)
        })
        .collect()
}

/// No link pays more than its purchase, and no bill takes a second payment for more than the first
/// left of it.
///
/// A link that is to be judged again waits while its purchase may be a duplicate (bill matching
/// design §7), so one corrected meanwhile keeps the link of before, which then counts for nothing.
async fn assert_paid_once(world: &World, owed: &Owed) {
    let mut paid: BTreeMap<PlannedItemId, Vec<i64>> = BTreeMap::new();
    for (payment, item, pays, _) in links(world).await {
        let one = world.one(payment).await;
        let shows = -one.amount_minor;
        let waits = one.flags.contains(&TransactionFlag::PossibleDuplicate);
        assert!(pays <= shows || waits, "a link pays more than its purchase");
        paid.entry(item).or_default().push(pays.min(shows));
    }
    for (item, payments) in paid {
        // The rest of a bill is paid by a tenth more than it at most.
        let is_once = payments.len() == 1 || payments.iter().sum::<i64>() * 10 <= owed[&item] * 11;
        assert!(is_once, "a bill is paid twice");
    }
}

/// Matching every payment with every bill again finds what the writes so far left. How many links
/// there are.
pub(super) async fn check(world: &World, owed: &Owed) -> usize {
    let left = links(world).await;
    let paying: BTreeSet<_> = left.iter().map(|link| link.0).collect();
    assert_eq!(paying.len(), left.len(), "a purchase pays two bills");
    assert_paid_once(world, owed).await;
    let store = &world.server.store;
    let all = "INSERT INTO bills_to_match (item_id) SELECT id FROM planned_items WHERE ? = ''";
    store.execute_unchecked_for_tests(all, "").await.unwrap();
    coffer_server::bills::look_again(store).await.unwrap();
    assert!(links(world).await == left, "a write left a bill unmatched");
    left.len()
}

/// What seeds 463 and 833 came to: a purchase resembles the lines of two later files, and the person
/// has merged it with the last one only. It may still be the other, so its link waits at the amount
/// of before, and follows once the person tells the two apart.
#[tokio::test]
async fn a_link_follows_a_correction_once_no_question_is_left() {
    let line = |amount: &str| format!("2026-11-29,2026-11-30,BAKERY,,Bought,{amount},Ada");
    let world = world().await;
    let card = world.card(&[&line("13.80")]).await;
    let old = world.purchases(card).await[0].id;
    let owed = owe(&world, category(&world, "Food").await).await;
    let bakery = *owed.iter().find(|(_, minor)| **minor == 1_500).unwrap().0;
    let pays = |minor| BTreeSet::from([(old, bakery, minor, "name")]);
    let first = world.bring(old, &line("11.00")).await;
    let second = world.bring_beside(&[old, first], &line("12.60")).await;

    world.merge(old, second).await;

    assert_eq!(world.one(old).await.amount_minor, -1_260);
    assert_eq!(links(&world).await, pays(1_380));
    assert_eq!(check(&world, &owed).await, 1);
    let ledger = &world.server.ledger;
    let told = ledger.dismiss_duplicate(&world.alice, old, &[first]).await;
    told.unwrap();
    assert_eq!(links(&world).await, pays(1_260));
    check(&world, &owed).await;
}
