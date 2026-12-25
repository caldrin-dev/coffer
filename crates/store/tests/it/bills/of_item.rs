//! What is said once of an item (migration 0064): one of each kind, with what taking an end back
//! needs, until the item goes.

use std::borrow::Cow;

use coffer_store::{BillItemAnswer, BillItemSaid, Form, FoundDatabase, Store, StoreTx};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};

use super::*;

const ENDED: BillItemSaid = BillItemSaid::Ended {
    had_end_on: Some(date(2027, 12, 31)),
    schedule_changed: false,
};

async fn change_schedule(tx: &mut StoreTx, item: PlannedItemId) {
    let (today, from) = (date(2027, 6, 2), EffectiveFrom::Month(read_month()));
    tx.add_plan_schedule(item, today, from, weekly(), false)
        .await
        .unwrap();
}

#[tokio::test]
async fn what_is_said_of_an_item_is_one_of_each_kind_until_it_goes() {
    let world = world().await;
    let people = people(&world).await;
    let mut tx = world.store.begin().await.unwrap();
    let mut items = Vec::new();
    for _ in 0..2 {
        let item = tx.insert_planned_item(world.new_item(weekly())).await;
        items.push(item.unwrap().id);
    }
    let [item, other] = items[..] else {
        panic!("two items");
    };
    let says = |said, on, by| BillItemAnswer {
        item,
        said,
        from: on,
        by,
        at: at(5),
    };
    change_schedule(&mut tx, item).await;
    let outside = says(BillItemSaid::PaidOutside, DUE, people.member);
    let ended = says(ENDED, DUE, people.agent);
    tx.put_bill_item_answer(&outside).await.unwrap();
    tx.put_bill_item_answer(&ended).await.unwrap();
    assert_eq!(tx.bill_item_answers(item).await.unwrap(), [ended, outside]);
    // More often than the item's own was.
    for _ in 0..2 {
        change_schedule(&mut tx, other).await;
    }
    assert_eq!(tx.bill_item_answers(other).await.unwrap(), []);
    let kept = tx.bill_item_answers(item).await.unwrap();
    assert_eq!(kept, [ended, outside], "another item's schedule is its own");

    change_schedule(&mut tx, item).await;
    let kept = tx.bill_item_answers(item).await.unwrap();
    let changed = BillItemSaid::Ended {
        had_end_on: Some(date(2027, 12, 31)),
        schedule_changed: true,
    };
    assert_eq!(kept[0].said, changed);

    // Said anew, it takes the place of the one there was, and goes by the schedule there is.
    let anew = says(ENDED, date(2027, 4, 1), people.member);
    tx.put_bill_item_answer(&anew).await.unwrap();
    assert_eq!(tx.bill_item_answers(item).await.unwrap(), [anew, outside]);

    tx.delete_bill_item_answer(item, ENDED).await.unwrap();
    assert_eq!(tx.bill_item_answers(item).await.unwrap(), [outside]);
    let again = tx.delete_bill_item_answer(item, ENDED).await;
    assert!(matches!(again, Err(StoreError::NotFound)));
    tx.delete_planned_item(item).await.unwrap();
    assert_eq!(tx.bill_item_answers(item).await.unwrap(), []);
    tx.commit().await.unwrap();
}

/// Branches land in another order than their numbers, so a database can have a later migration
/// before an earlier one: here 0064 before 0063, and none that came after both. The next opening
/// gives it the ones it lacks.
#[tokio::test]
async fn a_migration_that_comes_after_a_later_one_is_still_applied() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let options = SqliteConnectOptions::new().filename(&path);
    let pool = SqlitePool::connect_with(options.create_if_missing(true));
    let pool = pool.await.unwrap();
    let mut without = sqlx::migrate!("./migrations");
    let others = without.iter();
    let others = others
        .filter(|one| one.version <= 64 && one.version != 63)
        .cloned();
    without.migrations = Cow::Owned(others.collect());
    without.run(&pool).await.unwrap();
    pool.close().await;

    let found = FoundDatabase::open(&path).await.unwrap();
    assert_eq!(found.form(), Form::Older);
    drop(found.into_store().await.unwrap());

    let found = FoundDatabase::open(&path).await.unwrap();
    assert_eq!(found.form(), Form::Current);
    assert_eq!(found.version(), Store::newest_version());
}
