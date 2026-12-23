//! What a month's buckets read besides the forecast of its day: every transaction the record of
//! closed months needs and today's forecast, at the same moment as everything else.

use coffer_domain::money::{Currency, Money};
use coffer_store::{BucketsData, GoalSpent, MonthsToRead, SpentTransactionRow};
use jiff::civil::{Date, date};

use super::super::plan::{World, world};
use super::{AS_OF, read_forecast};

const LAST_OF_OCTOBER: Date = date(2026, 10, 31);

impl World {
    /// The buckets' data at `as_of`, on `AS_OF`, with these other months.
    async fn read(&self, as_of: Date, months: Option<MonthsToRead>) -> BucketsData {
        self.store
            .buckets_data(as_of, AS_OF, |_| months)
            .await
            .unwrap()
    }
}

/// From the first day asked to the last, as far as today's balance shows, though October's last
/// balance is of the 28th: its forecast stops there, and the record doesn't.
#[tokio::test]
async fn the_days_asked_are_read_as_todays_balance_shows_them() {
    let world = world().await;
    world.balance(world.account, date(2026, 10, 28), 0).await;
    world.balance(world.account, date(2026, 11, 13), 0).await;
    for (on, minor_units) in [
        (date(2026, 8, 23), -1),
        (date(2026, 8, 24), -20),
        (date(2026, 10, 2), 300),
        (date(2026, 10, 30), -4_000),
        (date(2026, 11, 13), -50_000),
        (date(2026, 11, 14), -600_000),
    ] {
        world.spend(world.account, on, minor_units).await;
    }
    let read = |last| MonthsToRead {
        days: (date(2026, 8, 24), last),
        counted_from: date(2026, 10, 1),
        with_today: false,
    };
    let posted = |data: &BucketsData| -> Vec<(Date, i64)> {
        data.spent_transactions
            .iter()
            .map(|row| (row.posted_on, row.spent_minor))
            .collect()
    };

    let through_today = world.read(LAST_OF_OCTOBER, Some(read(AS_OF))).await;
    let through_november_12 = world
        .read(LAST_OF_OCTOBER, Some(read(date(2026, 11, 12))))
        .await;

    let shown = [
        (date(2026, 8, 24), 20),
        (date(2026, 10, 2), -300),
        (date(2026, 10, 30), 4_000),
        (date(2026, 11, 13), 50_000),
    ];
    assert_eq!(posted(&through_today), shown);
    assert_eq!(posted(&through_november_12), shown[..3]);
    let of_october: Vec<Date> = through_today
        .forecast
        .spent_transactions
        .iter()
        .map(|row| row.posted_on)
        .collect();
    assert_eq!(of_october, [date(2026, 10, 2)], "the forecast's own");
}

/// October's buckets, read with payments through 30 November: a November payment is there to pay
/// an October bill, as far as the balance of that later day shows it. What October's forecast reads
/// of its payments, its spending and its balances stays as of 31 October.
#[tokio::test]
async fn a_later_payment_is_read_and_leaves_the_months_forecast_alone() {
    let world = world().await;
    let next_month_end = date(2026, 11, 30);
    world.balance(world.account, LAST_OF_OCTOBER, 100).await;
    world.balance(world.account, date(2026, 11, 10), 200).await;
    world.spend(world.account, date(2026, 10, 30), -10).await;
    world.spend(world.account, date(2026, 11, 3), -20).await;
    world.spend(world.account, date(2026, 11, 12), -30).await;

    let october = read_forecast(&world.store, LAST_OF_OCTOBER).await;
    let data = world
        .store
        .buckets_data(LAST_OF_OCTOBER, next_month_end, |_| {
            Some(MonthsToRead {
                days: (date(2026, 10, 1), next_month_end),
                counted_from: date(2026, 10, 1),
                with_today: false,
            })
        })
        .await
        .unwrap();

    let posted = |rows: &[SpentTransactionRow]| -> Vec<(Date, i64)> {
        rows.iter()
            .map(|row| (row.posted_on, row.spent_minor))
            .collect()
    };
    let shown = [(date(2026, 10, 30), 10), (date(2026, 11, 3), 20)];
    assert_eq!(posted(&october.spent_transactions), shown[..1]);
    assert_eq!(posted(&data.forecast.spent_transactions), shown[..1]);
    assert_eq!(posted(&data.spent_transactions), shown);
    assert!(
        data.forecast.category_spent == october.category_spent,
        "the month's spending"
    );
    assert!(
        data.forecast.accounts == october.accounts,
        "the month's balances"
    );
}

/// Today's forecast is read beside a past month's only when it is asked for, and never twice.
#[tokio::test]
async fn todays_forecast_is_read_when_asked() {
    let world = world().await;
    world.balance(world.account, LAST_OF_OCTOBER, 0).await;
    world.balance(world.account, AS_OF, 0).await;
    world.spend(world.account, date(2026, 10, 2), -10).await;
    world.spend(world.account, date(2026, 11, 2), -200).await;
    let asked = |with_today| {
        Some(MonthsToRead {
            days: (date(2026, 10, 1), AS_OF),
            counted_from: date(2026, 10, 1),
            with_today,
        })
    };

    let october = world.read(LAST_OF_OCTOBER, asked(true)).await;
    assert_eq!(october.forecast.category_spent[0].spent_minor, 10);
    let today = october.today.unwrap();
    assert_eq!(today.category_spent[0].spent_minor, 200);

    let alone = world.read(LAST_OF_OCTOBER, asked(false)).await;
    assert!(alone.today.is_none(), "not asked for");
    let november = world.read(AS_OF, asked(true)).await;
    assert!(november.today.is_none(), "it is the forecast read already");
}

#[tokio::test]
async fn no_month_asked_reads_the_forecasts_data_alone() {
    let world = world().await;
    world.balance(world.account, AS_OF, 0).await;
    world.spend(world.account, date(2026, 11, 2), -10).await;

    let data = world.read(AS_OF, None).await;

    assert_eq!(data.spent_transactions, []);
    assert!(data.today.is_none());
    assert_eq!(data.forecast.category_spent[0].spent_minor, 10);
}

/// A purchase stored between the parts of the read is in none of them.
#[tokio::test(flavor = "multi_thread")]
async fn every_part_sees_one_moment() {
    let world = world().await;
    world.balance(world.account, LAST_OF_OCTOBER, 0).await;
    world.balance(world.account, AS_OF, 0).await;
    world.spend(world.account, date(2026, 11, 2), -10).await;

    let data = world
        .store
        .buckets_data(LAST_OF_OCTOBER, AS_OF, |_| {
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(world.spend(
                    world.account,
                    date(2026, 11, 3),
                    -200,
                ));
            });
            Some(MonthsToRead {
                days: (date(2026, 11, 1), AS_OF),
                counted_from: date(2026, 10, 1),
                with_today: true,
            })
        })
        .await
        .unwrap();

    let [row] = data.spent_transactions.as_slice() else {
        panic!("expected the one purchase stored before the read");
    };
    assert_eq!(row.spent_minor, 10);
    assert_eq!(data.today.unwrap().category_spent[0].spent_minor, 10);
    assert_eq!(world.category_spent().await, [210], "it was stored");
}

/// Read alone or inside a change, what each goal spent is as far as the day asked for.
#[tokio::test]
async fn goal_spending_reads_the_same_alone_and_inside_a_change() {
    let world = world().await;
    let goal = world.goal().await;
    world.balance(world.account, date(2026, 11, 10), 0).await;
    world
        .spend_on_goal(world.account, date(2026, 11, 2), goal, -70)
        .await;
    world
        .spend_on_goal(world.account, date(2026, 11, 12), goal, -5)
        .await;

    let alone = world.store.goals_used(AS_OF).await.unwrap();
    let mut tx = world.store.begin().await.unwrap();
    let inside = tx.goals_used(AS_OF).await.unwrap();
    drop(tx);

    let spent = Money {
        minor_units: 70,
        currency: Currency::parse("USD").unwrap(),
    };
    let spent = GoalSpent {
        goal,
        spent,
        by_start: Money {
            minor_units: 0,
            ..spent
        },
    };
    assert_eq!(alone.spent, [spent]);
    assert_eq!(inside, alone);
}
