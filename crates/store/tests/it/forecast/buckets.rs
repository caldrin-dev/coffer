//! What a month's buckets read besides the forecast's: the months before, for the budgets that
//! repeat less often than monthly, at the same moment as everything else.

use coffer_domain::plan::CalendarMonth;
use coffer_store::BucketsData;
use jiff::civil::{Date, date};

use super::super::plan::{World, world};
use super::AS_OF;

fn month(first_day: Date) -> CalendarMonth {
    CalendarMonth::of(first_day).unwrap()
}

impl World {
    async fn since(&self, first: Option<Date>) -> BucketsData {
        self.store
            .buckets_data(AS_OF, AS_OF, |_| first.map(month))
            .await
            .unwrap()
    }
}

/// By month, net of refunds, from the first month asked through `as_of`, and all of it as far as
/// `as_of`'s balance shows: no balance is needed in the month itself.
#[tokio::test]
async fn the_months_before_are_read_one_by_one() {
    let world = world().await;
    world.balance(world.account, date(2026, 11, 13), 0).await;
    world.spend(world.account, date(2026, 8, 31), -1).await;
    world.spend(world.account, date(2026, 9, 1), -10).await;
    world.spend(world.account, date(2026, 9, 30), -200).await;
    world.spend(world.account, date(2026, 10, 2), 3_000).await;
    world
        .spend(world.account, date(2026, 11, 13), -40_000)
        .await;
    world
        .spend(world.account, date(2026, 11, 14), -500_000)
        .await;

    let data = world.since(Some(date(2026, 9, 1))).await;

    let since = data.since.unwrap();
    let spent: Vec<_> = since
        .category_spent
        .iter()
        .map(|(month, row)| (month.first_day(), row.category, row.spent_minor))
        .collect();
    assert_eq!(
        spent,
        [
            (date(2026, 9, 1), world.category, 210),
            (date(2026, 10, 1), world.category, -3_000),
            (date(2026, 11, 1), world.category, 40_000),
        ]
    );
    let posted: Vec<Date> = since
        .spent_transactions
        .iter()
        .map(|row| row.posted_on)
        .collect();
    assert_eq!(
        posted,
        [
            date(2026, 8, 31),
            date(2026, 9, 1),
            date(2026, 9, 30),
            date(2026, 10, 2),
            date(2026, 11, 13),
        ],
        "from the days a bill of the first month may have been paid on"
    );
}

#[tokio::test]
async fn no_month_asked_reads_the_forecasts_data_alone() {
    let world = world().await;
    world.balance(world.account, AS_OF, 0).await;
    world.spend(world.account, date(2026, 11, 2), -10).await;

    let data = world.since(None).await;

    assert_eq!(data.since, None);
    let forecast = world.store.forecast_data(AS_OF, AS_OF).await.unwrap();
    assert_eq!(data.forecast, forecast);
}

/// A purchase stored between the two parts of the read is in neither.
#[tokio::test(flavor = "multi_thread")]
async fn both_parts_see_one_moment() {
    let world = world().await;
    world.balance(world.account, AS_OF, 0).await;
    world.spend(world.account, date(2026, 11, 2), -10).await;

    let data = world
        .store
        .buckets_data(AS_OF, AS_OF, |_| {
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(world.spend(
                    world.account,
                    date(2026, 11, 3),
                    -200,
                ));
            });
            Some(month(AS_OF))
        })
        .await
        .unwrap();

    assert_eq!(data.forecast.category_spent[0].spent_minor, 10);
    let since = data.since.unwrap();
    assert_eq!(since.category_spent[0].1.spent_minor, 10);
    assert_eq!(since.spent_transactions, data.forecast.spent_transactions);
    assert_eq!(world.category_spent().await, [210], "it was stored");
}

/// Read alone or inside a change, what each goal spent is what a forecast that day reads.
#[tokio::test]
async fn goal_spending_reads_as_the_forecasts() {
    let world = world().await;
    let goal = world.goal().await;
    world.balance(world.account, date(2026, 11, 10), 0).await;
    world
        .spend_on_goal(world.account, date(2026, 11, 2), goal, -70)
        .await;
    world
        .spend_on_goal(world.account, date(2026, 11, 12), goal, -5)
        .await;

    let alone = world.store.goal_spent(AS_OF).await.unwrap();
    let mut tx = world.store.begin().await.unwrap();
    let inside = tx.goal_spent(AS_OF).await.unwrap();
    drop(tx);

    assert_eq!(alone, [(goal, 70)]);
    assert_eq!(inside, alone);
    let forecast = world.store.forecast_data(AS_OF, AS_OF).await.unwrap();
    assert_eq!(forecast.goal_spent, alone);
}
