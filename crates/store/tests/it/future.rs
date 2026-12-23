//! Future's settings, and the year of income and spending its projection reads: what counts is
//! what the spending report counts, and money filed nowhere that left is spending too.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::accounts::{AccountKind, AccountName, BelongsTo, LiquidityClass};
use coffer_domain::future::{FutureSettings, SavingMonth};
use coffer_domain::fx::{Conversion, convert};
use coffer_domain::identity::{DisplayName, Role, Username};
use coffer_domain::ids::{AccountId, CategoryId, MemberId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::PlanSchedule;
use coffer_domain::transactions::{
    CategoryGroupName, CategoryKind, CategoryName, Description, SplitInput, TransactionOrigin,
};
use coffer_store::{
    Attribution, NewAccount, NewCategory, NewCategoryGroup, NewMember, NewTransaction,
    NewTransferLink,
};
use jiff::civil::{Date, date};

use super::plan::{World, at, world};

/// The window is 2026-01-01 to before 2027-01-01.
const TODAY: Date = date(2027, 1, 15);

fn cur(code: &str) -> Currency {
    Currency::parse(code).unwrap()
}

fn money(minor_units: i64, code: &str) -> Money {
    Money {
        minor_units,
        currency: cur(code),
    }
}

fn by(member: Option<MemberId>) -> Attribution {
    Attribution {
        member,
        agent: None,
        system: member.is_none().then(|| "system:test".into()),
        rule: None,
        at: at(0),
    }
}

async fn account(
    world: &World,
    code: &str,
    liquidity: LiquidityClass,
    belongs_to: BelongsTo,
) -> AccountId {
    let counted = belongs_to == BelongsTo::Household;
    let mut tx = world.store.begin().await.unwrap();
    let record = tx
        .insert_account(NewAccount {
            id: AccountId::new(),
            name: AccountName::parse("Another").unwrap(),
            kind: AccountKind::Checking,
            currency: cur(code),
            liquidity,
            liquidity_overridden: true,
            include_in_net_worth: counted,
            include_in_forecast: counted,
            created_at: at(0),
            belongs_to,
            belongs_to_overridden: false,
            beneficiary: None,
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    record.id
}

async fn category(world: &World, kind: CategoryKind) -> CategoryId {
    let mut tx = world.store.begin().await.unwrap();
    let group = tx
        .insert_category_group(NewCategoryGroup {
            name: CategoryGroupName::parse("Other").unwrap(),
            position: None,
            created_at: at(0),
        })
        .await
        .unwrap();
    let category = tx
        .insert_category(NewCategory {
            group: group.id,
            name: CategoryName::parse("Other").unwrap(),
            kind,
            position: None,
            created_at: at(0),
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    category.id
}

/// What a transaction is filed as.
#[derive(Clone, Copy)]
enum Filed {
    Nowhere,
    Under(CategoryId),
    ForGoal(CategoryId, PlannedItemId),
}

async fn transaction(
    world: &World,
    (account, code): (AccountId, &str),
    posted_on: Date,
    minor_units: i64,
    filed: Filed,
    pending: bool,
) -> TransactionId {
    let mut tx = world.store.begin().await.unwrap();
    let record = tx
        .insert_transaction(NewTransaction {
            origin: TransactionOrigin::Manual,
            account,
            posted_on,
            transacted_on: None,
            pending,
            amount_minor: minor_units,
            currency: cur(code),
            raw_description: Description::parse("Purchase").unwrap(),
            imported_payee: None,
            memo: None,
            notes: None,
            created_at: at(0),
        })
        .await
        .unwrap();
    let (category, goal) = match filed {
        Filed::Nowhere => (None, None),
        Filed::Under(category) => (Some(category), None),
        Filed::ForGoal(category, goal) => (Some(category), Some(goal)),
    };
    if let Some(category) = category {
        let split = SplitInput {
            category,
            minor_units,
            goal,
        };
        tx.replace_splits(record.id, &[split], by(None))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    record.id
}

/// A posted transaction on the world's USD checking account.
async fn posted(world: &World, on: Date, minor_units: i64, filed: Filed) -> TransactionId {
    transaction(world, (world.account, "USD"), on, minor_units, filed, false).await
}

fn usd_month(month: &str, income_minor: i64, spending_minor: i64) -> SavingMonth {
    SavingMonth {
        month: month.parse().unwrap(),
        currency: cur("USD"),
        income_minor,
        spending_minor,
        spending_left_out_minor: 0,
        duplicate_income_minor: 0,
    }
}

async fn months(world: &World) -> Vec<SavingMonth> {
    world.store.future_data(TODAY).await.unwrap().saving_months
}

async fn save(world: &World, settings: &FutureSettings) {
    let mut tx = world.store.begin().await.unwrap();
    tx.set_future_settings(settings).await.unwrap();
    assert_eq!(
        tx.future_settings().await.unwrap(),
        *settings,
        "a transaction sees its own writes"
    );
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn fresh_settings_are_the_defaults() {
    let world = world().await;
    assert_eq!(
        world.store.future_settings().await.unwrap(),
        FutureSettings::default()
    );
    let data = world.store.future_data(TODAY).await.unwrap();
    assert_eq!(data.settings, FutureSettings::default());
    assert_eq!(data.saving_months, [], "no transaction yet");
    assert_eq!(data.first_transaction, None, "no transaction yet");
}

#[tokio::test]
async fn settings_round_trip() {
    let world = world().await;
    let most = 1_000_000_000_000_000;
    for settings in [
        FutureSettings {
            target: Some(money(200_000_000, "USD")),
            growth_bp: Some(-500),
            monthly_saving: Some(money(-300_000, "EUR")),
            include_house: true,
        },
        FutureSettings {
            target: Some(money(most, "JPY")),
            growth_bp: Some(1_500),
            monthly_saving: Some(money(-most, "JPY")),
            include_house: false,
        },
        FutureSettings::default(),
    ] {
        assert_eq!(settings.validate(), Ok(()), "what the types allow");
        save(&world, &settings).await;
        assert_eq!(world.store.future_settings().await.unwrap(), settings);
        assert_eq!(
            world.store.future_data(TODAY).await.unwrap().settings,
            settings
        );
    }
}

#[tokio::test]
async fn a_target_without_its_currency_is_refused_by_the_table() {
    let world = world().await;
    let pool = world.pool().await;
    for refused in [
        "UPDATE future_settings SET target_minor = 5",
        "UPDATE future_settings SET target_currency = 'USD'",
        "UPDATE future_settings SET saving_minor = 5",
        "UPDATE future_settings SET saving_currency = 'USD'",
        "UPDATE future_settings SET target_minor = 0, target_currency = 'USD'",
        "UPDATE future_settings SET target_minor = 5, target_currency = 'usd'",
        "UPDATE future_settings SET growth_bp = 1501",
        "UPDATE future_settings SET growth_bp = -501",
        "UPDATE future_settings SET include_house = 2",
        "INSERT INTO future_settings (id) VALUES (2)",
    ] {
        assert!(
            sqlx::query(refused).execute(&pool).await.is_err(),
            "the table takes: {refused}"
        );
    }
    pool.close().await;
}

#[tokio::test]
async fn future_data_reads_twelve_complete_months() {
    let world = world().await;
    let salary = Filed::Under(category(&world, CategoryKind::Income).await);
    let food = Filed::Under(world.category);
    posted(&world, date(2025, 12, 31), 1, salary).await;
    posted(&world, date(2026, 1, 1), 500_000, salary).await;
    posted(&world, date(2026, 1, 9), -400_000, food).await;
    posted(&world, date(2026, 1, 9), 10_000, food).await;
    posted(&world, date(2026, 1, 9), -20_000, Filed::Nowhere).await;
    posted(&world, date(2026, 1, 9), 70_000, Filed::Nowhere).await;
    posted(&world, date(2026, 12, 31), -300, food).await;
    posted(&world, date(2027, 1, 1), 1, salary).await;

    assert_eq!(
        months(&world).await,
        [
            // A refund lowers spending, an uncategorized outflow raises it, and a deposit
            // filed nowhere isn't income yet.
            usd_month("2026-01", 500_000, 410_000),
            usd_month("2026-12", 0, 300),
        ]
    );
}

#[tokio::test]
async fn what_is_neither_income_nor_spending_is_not_read() {
    let world = world().await;
    let on = date(2026, 5, 5);
    let food = Filed::Under(world.category);
    let sweep = Filed::Under(category(&world, CategoryKind::Transfer).await);
    let spendable = LiquidityClass::Cash;
    let sister = account(&world, "USD", spendable, BelongsTo::SomeoneElse).await;
    let broker = account(
        &world,
        "USD",
        LiquidityClass::Invested,
        BelongsTo::Household,
    )
    .await;

    posted(&world, on, -500, sweep).await;
    transaction(&world, (world.account, "USD"), on, -500, food, true).await;
    transaction(&world, (sister, "USD"), on, -500, food, false).await;
    transaction(&world, (sister, "USD"), on, -500, Filed::Nowhere, false).await;
    transaction(&world, (broker, "USD"), on, -500, Filed::Nowhere, false).await;

    assert_eq!(months(&world).await, []);
}

#[tokio::test]
async fn linked_money_only_moved() {
    let world = world().await;
    let on = date(2026, 5, 5);
    let food = Filed::Under(world.category);
    let savings = account(&world, "USD", LiquidityClass::Cash, BelongsTo::Household).await;
    let outflow = posted(&world, on, -500, food).await;
    let inflow = transaction(&world, (savings, "USD"), on, 500, Filed::Nowhere, false).await;
    assert_eq!(months(&world).await, [usd_month("2026-05", 0, 500)]);

    let mut tx = world.store.begin().await.unwrap();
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
    tx.insert_transfer_link(NewTransferLink {
        outflow,
        inflow,
        by: by(Some(member.id)),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(months(&world).await, [], "a movement isn't spending");
}

/// The charges a provider took back or revised aren't in the spending, and income that may be
/// there twice is, so both are read beside them.
#[tokio::test]
async fn what_the_flags_make_doubtful_is_read() {
    let world = world().await;
    let salary = Filed::Under(category(&world, CategoryKind::Income).await);
    let on = date(2026, 5, 5);
    posted(&world, on, -500, Filed::Under(world.category)).await;
    posted(&world, on, 800, salary).await;
    let pool = world.pool().await;
    for flags in [
        "UPDATE transactions SET flag_source_removed = 1 WHERE amount_minor = -500",
        "UPDATE transactions SET flag_possible_duplicate = 1 WHERE amount_minor = 800",
    ] {
        sqlx::query(flags).execute(&pool).await.unwrap();
    }
    pool.close().await;

    let doubtful = SavingMonth {
        spending_left_out_minor: 500,
        duplicate_income_minor: 800,
        ..usd_month("2026-05", 800, 0)
    };
    assert_eq!(months(&world).await, [doubtful]);
}

/// Each account's part adds up to the income less the spending the saving is made of, and only
/// a transfer from cash with no link is unexplained.
#[tokio::test]
async fn the_flows_agree_with_the_income_and_spending() {
    let world = world().await;
    let on = date(2026, 5, 5);
    let salary = Filed::Under(category(&world, CategoryKind::Income).await);
    let sweep = Filed::Under(category(&world, CategoryKind::Transfer).await);
    let invested = LiquidityClass::Invested;
    let broker = account(&world, "USD", invested, BelongsTo::Household).await;
    posted(&world, on, 5_000, salary).await;
    posted(&world, on, -700, Filed::Under(world.category)).await;
    posted(&world, on, -30, Filed::Nowhere).await;
    posted(&world, on, -400, sweep).await;
    posted(&world, on, 150, sweep).await;
    transaction(&world, (world.account, "USD"), on, -9, sweep, true).await;
    transaction(&world, (broker, "USD"), on, 60, salary, false).await;
    transaction(&world, (broker, "USD"), on, -90, sweep, false).await;

    let data = world.store.future_data(TODAY).await.unwrap();
    assert_eq!(data.saving_months, [usd_month("2026-05", 5_060, 730)]);
    let mut nets: Vec<i64> = data
        .flows
        .accounts
        .iter()
        .map(|row| row.net_minor)
        .collect();
    nets.sort_unstable();
    assert_eq!(nets, [60, 4_270], "5,060 - 730 in all");
    let out: Vec<_> = (data.flows.out.iter())
        .map(|row| (row.to, row.minor, row.unexplained_minor))
        .collect();
    assert_eq!(out, [(None, 400, 400)], "a brokerage's trades aren't read");
    let back: Vec<i64> = data.flows.unlinked_in.iter().map(|row| row.minor).collect();
    assert_eq!(back, [150]);
}

/// As the spending report has it, not plan versus actual, where a goal's money is on the
/// goal's own line: it left net worth.
#[tokio::test]
async fn money_spent_on_a_goal_is_spending() {
    let world = world().await;
    let goal = world
        .insert(world.new_item(PlanSchedule::Goal {
            start_on: date(2026, 1, 1),
            due_on: date(2026, 7, 1),
            completed: false,
        }))
        .await;
    let on = date(2026, 5, 5);
    posted(&world, on, -500, Filed::ForGoal(world.category, goal)).await;
    posted(&world, on, -20, Filed::Under(world.category)).await;

    let read = months(&world).await;
    assert_eq!(read, [usd_month("2026-05", 0, 520)]);

    let june = date(2026, 6, 5);
    let sister = account(&world, "USD", LiquidityClass::Cash, BelongsTo::SomeoneElse).await;
    let for_goal = Filed::ForGoal(world.category, goal);
    transaction(&world, (sister, "USD"), june, -70, for_goal, false).await;
    assert_eq!(
        months(&world).await,
        read,
        "money that isn't the household's was never in its net worth"
    );
}

#[tokio::test]
async fn future_data_sees_the_first_transaction() {
    let world = world().await;
    let sister = account(&world, "USD", LiquidityClass::Cash, BelongsTo::SomeoneElse).await;
    let nowhere = Filed::Nowhere;
    transaction(
        &world,
        (sister, "USD"),
        date(2019, 1, 1),
        -5,
        nowhere,
        false,
    )
    .await;
    let checking = (world.account, "USD");
    transaction(&world, checking, date(2020, 1, 1), -5, nowhere, true).await;
    let first = async || {
        let data = world.store.future_data(TODAY).await.unwrap();
        data.first_transaction
    };
    assert_eq!(first().await, None, "none posted on the household's");

    posted(&world, date(2026, 11, 3), -5, nowhere).await;
    posted(&world, date(2021, 6, 7), -5, nowhere).await;
    assert_eq!(first().await, Some(date(2021, 6, 7)), "however old");
}

#[tokio::test]
async fn future_data_has_the_rates_to_convert_at_today() {
    let world = world().await;
    let abroad = account(&world, "GBP", LiquidityClass::Cash, BelongsTo::Household).await;
    let on = date(2026, 5, 5);
    transaction(&world, (abroad, "GBP"), on, -1_000, Filed::Nowhere, false).await;
    let mut tx = world.store.begin().await.unwrap();
    tx.set_display_currency(cur("USD")).await.unwrap();
    for (code, day, rate) in [
        ("GBP", date(2026, 5, 5), "0.5"),
        ("GBP", date(2027, 1, 12), "0.8"),
        ("USD", date(2027, 1, 14), "1.2"),
        ("USD", date(2027, 1, 16), "9"),
    ] {
        tx.set_manual_rate(cur(code), day, rate.parse().unwrap(), at(0))
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();

    let data = world.store.future_data(TODAY).await.unwrap();
    assert_eq!(data.saving_months.len(), 1);
    let converted = convert(1_000, cur("GBP"), cur("USD"), TODAY, &data.rates);
    assert!(
        matches!(converted, Conversion::Converted { minor: 1_500, .. }),
        "at the latest rates by today: 1.2 / 0.8"
    );
}

#[tokio::test]
async fn sums_too_large_are_refused() {
    let world = world().await;
    let food = Filed::Under(world.category);
    let on = date(2026, 5, 5);
    posted(&world, on, -i64::MAX, food).await;
    posted(&world, on, -i64::MAX, Filed::Nowhere).await;
    assert!(
        matches!(
            world.store.future_data(TODAY).await,
            Err(coffer_store::StoreError::SumTooLarge)
        ),
        "categorized and uncategorized spending together"
    );
}
