//! The household's few bills, which its cards' purchases may pay.

use std::collections::BTreeSet;

use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};

use super::super::World;

/// A link: its payment, the bill's item, what it pays and on what basis.
type Link = (TransactionId, PlannedItemId, i64, &'static str);

/// Bills of amounts that the cards' purchases often have: two paid by the amount alone and one by
/// its name, all due in the days of the files.
pub(super) async fn owe(world: &World, category: CategoryId) {
    for (minor_units, name) in [(1_200, None), (1_320, None), (1_500, Some("bakery"))] {
        world.owe(category, minor_units, name).await;
    }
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

/// Matching every payment with every bill again finds what the writes so far left. How many links
/// there are.
pub(super) async fn check(world: &World) -> usize {
    let left = links(world).await;
    let paying: BTreeSet<_> = left.iter().map(|link| link.0).collect();
    assert_eq!(paying.len(), left.len(), "a purchase pays two bills");
    for (payment, _, pays, _) in &left {
        let one = world.one(*payment).await;
        assert!(*pays <= -one.amount_minor, "a bill is paid too much");
    }
    let store = &world.server.store;
    let all = "INSERT INTO bills_to_match (item_id) SELECT id FROM planned_items WHERE ? = ''";
    store.execute_unchecked_for_tests(all, "").await.unwrap();
    coffer_server::bills::look_again(store).await.unwrap();
    assert!(links(world).await == left, "a write left a bill unmatched");
    left.len()
}
