//! How bills are paid (migration 0066): one word for each fact and day, until the item goes.

use coffer_domain::bills::{BillFact, BillWay, PaidFrom, PaidFromLabel};
use coffer_domain::ids::AccountId;
use coffer_store::BillWayRecord;

use super::*;

const LATER: Date = date(2027, 7, 1);

fn label(text: &str) -> BillWay {
    BillWay::PaidFrom(Some(PaidFrom::Other(PaidFromLabel::parse(text).unwrap())))
}

/// Said again for its day, a word takes the place of the one there, value, author and time. A word
/// without a day is one too, and the other fact of the same day is its own.
#[tokio::test]
async fn a_fact_has_one_word_for_each_day_until_its_item_goes() {
    let world = world().await;
    let people = people(&world).await;
    let mut tx = world.store.begin().await.unwrap();
    let mut items = Vec::new();
    for schedule in [weekly(), one_off()] {
        let item = tx.insert_planned_item(world.new_item(schedule)).await;
        items.push(item.unwrap().id);
    }
    let (item, once) = (items[0], items[1]);
    let says = |item, way: BillWay, from, by| BillWayRecord {
        item,
        way,
        from,
        by,
        at: at(5),
    };
    let is_on = |is_on| BillWay::Autopay(is_on);
    let first = says(item, is_on(Some(true)), Some(DUE), people.agent);
    let later = says(item, is_on(None), Some(LATER), people.member);
    let card = says(item, label("Green card"), Some(DUE), people.agent);
    let undated = says(once, is_on(Some(false)), None, people.member);
    for one in [&later, &card, &first, &undated] {
        tx.put_bill_way(one).await.unwrap();
    }
    let kept = tx.bill_ways_of(item).await.unwrap();
    assert_eq!(kept, [first.clone(), later.clone(), card.clone()], "by day");

    let mut anew = says(item, is_on(Some(false)), Some(DUE), people.member);
    anew.at = at(9);
    let mut once_anew = says(once, is_on(None), None, people.agent);
    once_anew.at = at(9);
    let nothing = says(item, BillWay::PaidFrom(None), Some(DUE), people.member);
    for one in [&anew, &once_anew, &nothing] {
        tx.put_bill_way(one).await.unwrap();
    }
    let kept = tx.bill_ways_of(item).await.unwrap();
    assert_eq!(kept, [anew.clone(), later, nothing], "in their places");
    assert_eq!(tx.bill_ways_of(once).await.unwrap(), [once_anew]);

    tx.delete_bill_way(once, BillFact::Autopay, None)
        .await
        .unwrap();
    assert_eq!(tx.bill_ways_of(once).await.unwrap(), []);
    tx.delete_bill_way(item, BillFact::Autopay, Some(LATER))
        .await
        .unwrap();
    for (fact, from) in [
        (BillFact::Autopay, Some(LATER)),
        (BillFact::PaidFrom, Some(LATER)),
        (BillFact::Autopay, None),
    ] {
        let again = tx.delete_bill_way(item, fact, from).await;
        assert!(matches!(again, Err(StoreError::NotFound)));
    }
    assert_eq!(tx.bill_ways_of(item).await.unwrap().len(), 2);
    tx.delete_planned_item(item).await.unwrap();
    assert_eq!(tx.every_bill_way().await.unwrap().rows, []);
    tx.commit().await.unwrap();
}

/// No word names an account that isn't there, and one that can't be read is named by its item and
/// takes no other along.
#[tokio::test]
async fn a_word_names_an_account_there_is_and_can_be_read() {
    let world = world().await;
    let people = people(&world).await;
    let mut tx = world.store.begin().await.unwrap();
    let item = tx.insert_planned_item(world.new_item(weekly())).await;
    let item = item.unwrap().id;
    let says = |way, from| BillWayRecord {
        item,
        way,
        from: Some(from),
        by: people.member,
        at: at(5),
    };
    let nowhere = BillWay::PaidFrom(Some(PaidFrom::Account(AccountId::new())));
    let card = says(label("Green card"), DUE);
    let is_on = says(BillWay::Autopay(Some(true)), DUE);
    for one in [&card, &is_on] {
        tx.put_bill_way(one).await.unwrap();
    }
    tx.commit().await.unwrap();
    let mut tx = world.store.begin().await.unwrap();
    let put = tx.put_bill_way(&says(nowhere, LATER)).await;
    assert!(put.is_err());
    drop(tx);

    let broken = "UPDATE bill_ways SET other = ? WHERE fact = 'paid_from'";
    let store = &world.store;
    let broken = store.execute_unchecked_for_tests(broken, "Green card 44171");
    broken.await.unwrap();
    let mut tx = world.store.begin().await.unwrap();
    let read = tx.every_bill_way().await.unwrap();
    assert_eq!(read.rows, [is_on]);
    assert_eq!(read.unreadable, [item.to_string()].into());
    assert!(tx.bill_ways_of(item).await.is_err());
}
