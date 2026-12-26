//! Which items a commit has held against what stood before it, and that a write which reached none
//! doesn't open the connection that reads that.

use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use coffer_domain::identity::{Actor, Via};
use coffer_store::{BillMatcher, SaidBy, StoreError, StoreTx, WholeBill};

use super::*;

/// Matches nothing, and keeps the items it is given to compare.
#[derive(Debug, Default)]
struct Keeping(Mutex<Vec<BTreeSet<PlannedItemId>>>);

impl BillMatcher for Keeping {
    fn match_touched<'t>(
        &'t self,
        tx: &'t mut StoreTx,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        Box::pin(async { tx.bills_matched(DUE, at(9), &BTreeSet::new()).await })
    }

    fn day(&self, _zone: Option<&coffer_domain::time::IanaZone>) -> Date {
        DUE
    }

    fn whole_bills<'t>(
        &'t self,
        _tx: &'t mut StoreTx,
        _day: Date,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<WholeBill>, StoreError>> + Send + 't>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn keep_whole<'t>(
        &'t self,
        _tx: &'t mut StoreTx,
        _agent: &'t Actor,
        _day: Date,
        _before: &'t [WholeBill],
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        Box::pin(async { Ok(()) })
    }

    fn note_lowered<'t>(
        &'t self,
        _tx: &'t mut StoreTx,
        _before: &'t mut StoreTx,
        items: &'t BTreeSet<PlannedItemId>,
        _asked: Option<(SaidBy, jiff::Timestamp)>,
    ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 't>> {
        self.0.lock().unwrap().push(items.clone());
        Box::pin(async { Ok(()) })
    }
}

/// Rent and storage share a payment, the phone has one of its own and water none.
#[tokio::test]
async fn a_commit_compares_the_items_it_reached_and_those_that_share_a_payment() {
    let world = world().await;
    let people = people(&world).await;
    let mut items = Vec::new();
    for _ in 0..4 {
        items.push(world.insert(world.new_item(one_off())).await);
    }
    let [rent, storage, phone, water] = items[..] else {
        unreachable!("four items");
    };
    let shared = transaction(&world, DUE, -4_000).await;
    let own = transaction(&world, DUE, -4_000).await;
    let unlinked = transaction(&world, DUE, -4_000).await;
    let mut tx = world.store.begin().await.unwrap();
    for (paid, item) in [(shared, rent), (shared, storage), (own, phone)] {
        let by = LinkMadeBy::Person(people.member);
        let link = link(paid, item, DUE, 1_000, by);
        tx.put_bill_payment(&link).await.unwrap();
    }
    tx.commit().await.unwrap();
    let matcher = Arc::new(Keeping::default());
    world.store.match_bills_with(matcher.clone());
    // Works off what was noted before there was a matcher.
    let mut tx = world.store.begin().await.unwrap();
    tx.match_bills().await.unwrap();
    tx.commit().await.unwrap();
    let agent = Actor {
        member: people.member.member,
        role: Role::Admin,
        via: Via::Agent {
            token: people.agent.agent.unwrap(),
            scope: Scope::Write,
            areas: TokenAreas::Everything,
        },
    };
    let agents = async || world.store.begin_for(&agent, at(20)).await.unwrap();
    let compared = || std::mem::take(&mut *matcher.0.lock().unwrap());

    let mut tx = agents().await;
    tx.delete_transaction(unlinked).await.unwrap();
    tx.commit().await.unwrap();
    agents().await.commit().await.unwrap();
    assert_eq!(compared(), []);
    assert!(!world.store.has_read_before_for_tests(), "nothing to read");

    // The bill beside it is known only by the link that goes.
    let mut tx = agents().await;
    let bill = BillId {
        item: rent,
        on: DUE,
    };
    tx.delete_bill_payment(shared, bill).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(compared(), [BTreeSet::from([rent, storage])]);
    assert!(world.store.has_read_before_for_tests());

    let mut tx = agents().await;
    tx.delete_transaction(own).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(compared(), [BTreeSet::from([phone])], "its link went too");

    let mut tx = agents().await;
    tx.delete_planned_item(water).await.unwrap();
    tx.commit().await.unwrap();
    let every = BTreeSet::from([rent, storage, phone, water]);
    assert_eq!(compared(), [every], "what paid it may pay any other now");

    // Nothing is written of any bill, so nothing can end by what a member writes.
    let mut tx = world.store.begin().await.unwrap();
    tx.delete_planned_item(storage).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(compared(), []);
}
