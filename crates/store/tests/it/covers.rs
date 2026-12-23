//! Covers in the store: each source survives a round trip, a month reads its own, the schema refuses
//! what the ledger never writes, and an item can't be deleted from under a cover.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::identity::{DisplayName, Role, Username};
use coffer_domain::ids::{CoverId, MemberId, PlannedItemId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    CoverSource, IntervalUnit, PlanDirection, PlanSchedule, PlanSpending, PlanTier, PlannedItemName,
};
use coffer_store::{CoverRecord, NewMember, NewPlannedItem, StoreError};
use jiff::civil::{Date, date};

use crate::forecast::read_forecast;
use crate::plan::{World, at, world};

fn usd(minor_units: i64) -> Money {
    Money {
        minor_units,
        currency: Currency::parse("USD").unwrap(),
    }
}

impl World {
    async fn alice(&self) -> MemberId {
        let mut tx = self.store.begin().await.unwrap();
        let member = tx
            .insert_member(NewMember {
                id: MemberId::new(),
                username: Username::parse("alice").unwrap(),
                display_name: DisplayName::parse("Alice").unwrap(),
                role: Role::Admin,
                created_at: at(0),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        member.id
    }

    async fn budget(&self, name: &str) -> PlannedItemId {
        let mut tx = self.store.begin().await.unwrap();
        let item = tx
            .insert_planned_item(NewPlannedItem {
                name: PlannedItemName::parse(name).unwrap(),
                category: self.category,
                amount: usd(100),
                direction: PlanDirection::Outflow,
                account_hint: None,
                notes: None,
                active: true,
                schedule: PlanSchedule::Recurring {
                    every: 1,
                    unit: IntervalUnit::Months,
                    anchor_on: date(2026, 1, 1),
                    end_on: None,
                },
                spending: Some(PlanSpending::Budget),
                tier: Some(PlanTier::Flexible),
                written_on: date(2026, 1, 1),
                created_at: at(0),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        item.id
    }

    async fn make(&self, record: &CoverRecord) -> Result<(), StoreError> {
        let mut tx = self.store.begin().await.unwrap();
        tx.insert_cover(record).await?;
        tx.commit().await
    }
}

fn cover(from: CoverSource, to: PlannedItemId, on: Date, member: MemberId) -> CoverRecord {
    CoverRecord {
        id: CoverId::new(),
        month: on.strftime("%Y-%m").to_string().parse().unwrap(),
        on,
        from,
        to,
        amount: usd(64),
        member,
        agent: None,
        created_at: at(5),
    }
}

#[tokio::test]
async fn covers_survive_a_round_trip_and_a_month_reads_its_own() {
    let world = world().await;
    let member = world.alice().await;
    let (hobbies, cafes) = (world.budget("Hobbies").await, world.budget("Cafes").await);
    let day = date(2026, 11, 10);
    let bucket = cover(CoverSource::Bucket(hobbies), cafes, day, member);
    let fund = cover(CoverSource::EmergencyFund, cafes, day, member);
    let later = cover(
        CoverSource::Bucket(cafes),
        hobbies,
        date(2026, 12, 1),
        member,
    );
    for one in [&later, &bucket, &fund] {
        world.make(one).await.unwrap();
    }

    let november = world.store.covers_in(bucket.month).await.unwrap();
    assert!(november == [bucket.clone(), fund.clone()], "in order");
    let read = async |as_of| read_forecast(&world.store, as_of).await.covers;
    let both = [bucket.clone(), fund.clone()];
    assert!(read(date(2026, 11, 1)).await == both, "the whole month's");
    let all = [bucket.clone(), fund.clone(), later.clone()];
    assert!(read(date(2026, 12, 31)).await == all, "and earlier ones");
    assert!(read(date(2026, 10, 31)).await.is_empty(), "made later");

    let mut tx = world.store.begin().await.unwrap();
    let of_hobbies = tx.covers_of_item(hobbies).await.unwrap();
    assert!(of_hobbies == [bucket.clone(), later], "on either side");
    tx.delete_cover(bucket.id).await.unwrap();
    let missing = tx.get_cover(bucket.id).await;
    assert!(matches!(missing, Err(StoreError::NotFound)));
    let again = tx.delete_cover(bucket.id).await;
    assert!(matches!(again, Err(StoreError::NotFound)));
    let other = tx.get_cover(fund.id).await.unwrap();
    assert!(other == fund, "the other stays");
}

#[tokio::test]
async fn the_schema_refuses_a_cover_that_makes_no_sense() {
    let world = world().await;
    let member = world.alice().await;
    let (hobbies, cafes) = (world.budget("Hobbies").await, world.budget("Cafes").await);
    let day = date(2026, 11, 10);
    let good = cover(CoverSource::Bucket(hobbies), cafes, day, member);
    let refused = [
        (
            "a day of another month",
            CoverRecord {
                on: date(2026, 12, 1),
                ..good.clone()
            },
        ),
        (
            "itself",
            CoverRecord {
                to: hobbies,
                ..good.clone()
            },
        ),
        (
            "nothing",
            CoverRecord {
                amount: usd(0),
                ..good.clone()
            },
        ),
        (
            "an unknown item",
            CoverRecord {
                to: PlannedItemId::new(),
                ..good.clone()
            },
        ),
    ];
    for (case, record) in refused {
        assert!(world.make(&record).await.is_err(), "{case}");
    }
    world.make(&good).await.unwrap();
}

#[tokio::test]
async fn an_item_a_cover_names_cant_be_deleted() {
    let world = world().await;
    let member = world.alice().await;
    let (hobbies, cafes) = (world.budget("Hobbies").await, world.budget("Cafes").await);
    let day = date(2026, 11, 10);
    let made = cover(CoverSource::Bucket(hobbies), cafes, day, member);
    world.make(&made).await.unwrap();

    for item in [hobbies, cafes] {
        let mut tx = world.store.begin().await.unwrap();
        assert!(tx.delete_planned_item(item).await.is_err());
    }
    let mut tx = world.store.begin().await.unwrap();
    tx.delete_cover(made.id).await.unwrap();
    tx.delete_planned_item(hobbies).await.unwrap();
}
