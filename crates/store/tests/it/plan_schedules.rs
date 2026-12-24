//! A recurring item's schedules by month (migration 0047): the first stays in the item's own row,
//! each later one is appended for this month or the next, and the database refuses to change
//! either. An upgrade leaves every item the one schedule it had.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::ids::{CategoryId, PlannedItemId};
use coffer_domain::plan::{
    CalendarMonth, EffectiveFrom, IntervalUnit, PlanSchedule, PlanSchedules,
};
use coffer_store::{PlannedItemChanges, Store, StoreError};
use jiff::civil::{Date, date};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan::{World, at, one_off, read_month, world};
use crate::plan_tiers::migrations_up_to;

const TODAY: Date = date(2027, 6, 10);

fn month(text: &str) -> CalendarMonth {
    text.parse().unwrap()
}

fn monthly(anchor_on: Date) -> PlanSchedule {
    PlanSchedule::Recurring {
        every: 1,
        unit: IntervalUnit::Months,
        anchor_on,
        end_on: None,
    }
}

fn goal() -> PlanSchedule {
    PlanSchedule::Goal {
        start_on: date(2027, 1, 1),
        due_on: date(2027, 12, 1),
        completed: false,
    }
}

async fn change(
    world: &World,
    item: PlannedItemId,
    from: EffectiveFrom,
    schedule: PlanSchedule,
) -> Result<(), StoreError> {
    let mut tx = world.store.begin().await.unwrap();
    tx.add_plan_schedule(item, TODAY, from, schedule, false)
        .await?;
    tx.commit().await
}

async fn count(world: &World) -> i64 {
    let pool = world.pool().await;
    let found = sqlx::query_scalar("SELECT count(*) FROM planned_item_schedules")
        .fetch_one(&pool)
        .await
        .unwrap();
    pool.close().await;
    found
}

/// One read alone and one read with every item say the same.
#[tokio::test]
async fn each_month_reads_the_schedule_it_had() {
    let world = world().await;
    let bill = world
        .insert(world.new_item(monthly(date(2027, 1, 5))))
        .await;
    let other = world
        .insert(world.new_item(monthly(date(2027, 1, 9))))
        .await;
    change(
        &world,
        bill,
        EffectiveFrom::NextMonth,
        monthly(date(2027, 1, 28)),
    )
    .await
    .unwrap();

    for (asked, day) in [("2027-01", 5), ("2027-06", 5), ("2027-07", 28)] {
        let asked = month(asked);
        let alone = world.store.get_planned_item(bill, asked).await.unwrap();
        assert_eq!(alone.schedule, monthly(date(2027, 1, day)), "{asked}");
        let all = world.store.list_planned_items(true, asked).await.unwrap();
        let listed = all.iter().find(|item| item.id == bill).unwrap();
        assert_eq!(listed.schedules, alone.schedules);
        let untouched = all.iter().find(|item| item.id == other).unwrap();
        assert_eq!(
            untouched.schedules,
            PlanSchedules::always(monthly(date(2027, 1, 9)))
        );
    }
}

/// A budget of June made yearly from 1 September starts in September and is monthly until then,
/// where a bill's new schedule holds from the month it is asked for. The values that come with the
/// budget's start with it, and none can wait for a month nothing starts in.
#[tokio::test]
async fn a_budgets_schedule_starts_with_its_first_date_and_its_values_too() {
    let world = world().await;
    let june = monthly(date(2027, 1, 5));
    let yearly = PlanSchedule::Recurring {
        every: 1,
        unit: IntervalUnit::Years,
        anchor_on: date(2027, 9, 1),
        end_on: None,
    };
    for (what, of_budget, in_july) in [("a budget", true, june), ("a bill", false, yearly)] {
        let item = world.insert(world.new_item(june)).await;
        let mut tx = world.store.begin().await.unwrap();
        tx.add_plan_schedule(item, TODAY, EffectiveFrom::ThisMonth, yearly, of_budget)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let read = world.store.get_planned_item(item, read_month()).await;
        let read = read.unwrap();
        assert_eq!(read.schedules.in_force(month("2027-07")), in_july, "{what}");
        assert_eq!(read.schedules.in_force(month("2027-09")), yearly, "{what}");

        let mut values = *read.versions.in_force(month("2027-06"));
        values.amount.minor_units += 1;
        for (starts, allowed) in [
            ("2027-09", of_budget),
            ("2027-10", false),
            ("2027-05", false),
        ] {
            let mut tx = world.store.begin().await.unwrap();
            let written = tx
                .add_waiting_plan_version(item, TODAY, month(starts), values)
                .await;
            assert_eq!(written.is_ok(), allowed, "{what}, {starts}");
            tx.commit().await.unwrap();
        }
        let read = world.store.get_planned_item(item, read_month()).await;
        let versions = read.unwrap().versions;
        assert_ne!(*versions.in_force(month("2027-08")), values, "{what}");
        let started = *versions.in_force(month("2027-09")) == values;
        assert_eq!(started, of_budget, "{what}");
    }
}

#[tokio::test]
async fn the_store_refuses_a_change_for_another_month_or_type() {
    let world = world().await;
    let bill = world
        .insert(world.new_item(monthly(date(2027, 1, 5))))
        .await;
    let once = world.insert(world.new_item(one_off())).await;
    let later = monthly(date(2027, 1, 28));

    for (what, from) in [("a past month", "2027-05"), ("in two months", "2027-08")] {
        let refused = change(&world, bill, EffectiveFrom::Month(month(from)), later).await;
        assert!(matches!(refused, Err(StoreError::Invalid(_))), "{what}");
    }
    let one_date = change(&world, bill, EffectiveFrom::ThisMonth, one_off()).await;
    assert!(matches!(one_date, Err(StoreError::Invalid(_))));
    let on_a_one_off = change(&world, once, EffectiveFrom::ThisMonth, later).await;
    assert!(on_a_one_off.is_err(), "a one-off has one schedule");

    assert_eq!(count(&world).await, 0);
}

/// A one-off's and a goal's one schedule changes in place. A recurring item's first is history.
#[tokio::test]
async fn only_a_recurring_items_first_schedule_is_frozen() {
    let world = world().await;
    let bill = world
        .insert(world.new_item(monthly(date(2027, 1, 5))))
        .await;
    let once = world.insert(world.new_item(one_off())).await;
    let saving = world.insert(world.new_item(goal())).await;
    let moved = PlanSchedule::OneOff {
        on: date(2027, 4, 1),
    };
    let completed = PlanSchedule::Goal {
        start_on: date(2027, 1, 1),
        due_on: date(2027, 12, 1),
        completed: true,
    };

    for (what, item, schedule, allowed) in [
        ("a bill", bill, monthly(date(2027, 1, 28)), false),
        ("a bill, unchanged", bill, monthly(date(2027, 1, 5)), true),
        ("a one-off", once, moved, true),
        ("a goal", saving, completed, true),
    ] {
        let changes = PlannedItemChanges {
            schedule: Some(schedule),
            ..PlannedItemChanges::default()
        };
        let mut tx = world.store.begin().await.unwrap();
        let written = tx.update_planned_item(item, changes, at(2)).await;
        assert_eq!(written.is_ok(), allowed, "{what}");
        if allowed {
            tx.commit().await.unwrap();
            let read = world.store.get_planned_item(item, read_month()).await;
            assert_eq!(read.unwrap().schedule, schedule, "{what}");
        }
    }
}

#[tokio::test]
async fn a_schedule_is_never_updated_or_deleted_but_with_its_item() {
    let world = world().await;
    let bill = world
        .insert(world.new_item(monthly(date(2027, 1, 5))))
        .await;
    change(
        &world,
        bill,
        EffectiveFrom::ThisMonth,
        monthly(date(2027, 1, 28)),
    )
    .await
    .unwrap();

    let pool = world.pool().await;
    for statement in [
        "UPDATE planned_item_schedules SET every = 2",
        "DELETE FROM planned_item_schedules",
    ] {
        let refused = sqlx::query(statement).execute(&pool).await;
        assert!(refused.is_err(), "{statement}");
    }
    pool.close().await;
    assert_eq!(count(&world).await, 1);

    let mut tx = world.store.begin().await.unwrap();
    tx.delete_planned_item(bill).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(count(&world).await, 0, "the item's own delete takes them");
}

/// A database of 0.4.0, whose last migration is 0029, with one item of each type.
#[tokio::test]
async fn an_upgrade_leaves_every_item_the_schedule_it_had() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    migrations_up_to(29).run(&pool).await.unwrap();
    let category = CategoryId::new();
    let [bill, once, saving] = [(); 3].map(|()| PlannedItemId::new());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "
INSERT INTO category_groups (id, name, position, created_at) VALUES ('group', 'Home', 0, 1);
INSERT INTO categories (id, group_id, name, kind, position, created_at)
    VALUES ('{category}', 'group', 'Rent', 'expense', 0, 1);
INSERT INTO planned_items (id, name, category_id, amount_minor, currency, direction, active,
        item_type, every, unit, anchor_on, end_on, spending, created_at, updated_at) VALUES
    ('{bill}', 'Rent', '{category}', 100, 'USD', 'outflow', 1, 'recurring', 2, 'weeks',
        '2027-01-05', '2028-01-31', 'bill', 1, 1);
INSERT INTO planned_items (id, name, category_id, amount_minor, currency, direction, active,
        item_type, one_off_on, created_at, updated_at) VALUES
    ('{once}', 'Repair', '{category}', 100, 'USD', 'outflow', 1, 'one_off', '2027-03-15', 1, 1);
INSERT INTO planned_items (id, name, category_id, amount_minor, currency, direction, active,
        item_type, goal_start_on, goal_due_on, goal_completed, created_at, updated_at) VALUES
    ('{saving}', 'Trip', '{category}', 100, 'USD', 'outflow', 1, 'goal', '2027-01-01',
        '2027-12-01', 0, 1, 1);
"
    )))
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();

    let fortnightly = PlanSchedule::Recurring {
        every: 2,
        unit: IntervalUnit::Weeks,
        anchor_on: date(2027, 1, 5),
        end_on: Some(date(2028, 1, 31)),
    };
    for (item, schedule) in [(bill, fortnightly), (once, one_off()), (saving, goal())] {
        let read = store.get_planned_item(item, read_month()).await.unwrap();
        assert_eq!(read.schedules, PlanSchedules::always(schedule));
    }

    // It then changes by month as any other.
    let mut tx = store.begin().await.unwrap();
    let new = monthly(date(2027, 1, 28));
    tx.add_plan_schedule(bill, TODAY, EffectiveFrom::ThisMonth, new, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let read = store.get_planned_item(bill, read_month()).await.unwrap();
    for past in ["2027-01", "2027-05"].map(month) {
        assert_eq!(
            read.schedules.occurrences_in(past),
            fortnightly.occurrences(past.first_day(), past.next().first_day()),
            "{past}"
        );
    }
    assert_eq!(read.schedules.in_force(month("2027-06")), new);
}
