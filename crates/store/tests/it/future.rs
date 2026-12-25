//! Future's settings, and the year of transactions its projection reads: facts only, summed by
//! what the calculation goes by. What they mean for the saving is checked in [`edge`].

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::accounts::{AccountKind, AccountName, BelongsTo, LiquidityClass};
use coffer_domain::future::FutureSettings;
use coffer_domain::fx::{Conversion, convert};
use coffer_domain::identity::{DisplayName, Role, Username};
use coffer_domain::ids::{AccountId, CategoryId, MemberId, PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::PlanSchedule;
use coffer_domain::transactions::{
    CategoryGroupName, CategoryKind, CategoryName, Description, SplitInput, TransactionOrigin,
};
use coffer_store::{
    AccountChanges, Attribution, NewAccount, NewCategory, NewCategoryGroup, NewMember,
    NewTransaction, NewTransferLink, StoreTx,
};
use jiff::civil::{Date, date};

use super::plan::{World, at, world};

mod edge;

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

/// An account net worth counts only when `counted`.
async fn account(
    world: &World,
    code: &str,
    (kind, liquidity): (AccountKind, LiquidityClass),
    belongs_to: BelongsTo,
    counted: bool,
) -> AccountId {
    let mut tx = world.store.begin().await.unwrap();
    let record = tx
        .insert_account(NewAccount {
            id: AccountId::new(),
            name: AccountName::parse("Another").unwrap(),
            kind,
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

/// Another cash account of the household's, in `code`.
async fn cash(world: &World, code: &str) -> AccountId {
    let sort = (AccountKind::Checking, LiquidityClass::Cash);
    account(world, code, sort, BelongsTo::Household, true).await
}

async fn sisters(world: &World) -> AccountId {
    let sort = (AccountKind::Checking, LiquidityClass::Cash);
    account(world, "USD", sort, BelongsTo::SomeoneElse, false).await
}

async fn close(world: &World, account: AccountId) {
    let mut tx = world.store.begin().await.unwrap();
    let changes = AccountChanges {
        closed_at: Some(Some(at(0))),
        ..AccountChanges::default()
    };
    tx.update_account(account, changes).await.unwrap();
    tx.commit().await.unwrap();
}

async fn category(world: &World, kind: CategoryKind) -> CategoryId {
    let mut tx = world.store.begin().await.unwrap();
    let group = tx
        .insert_category_group(NewCategoryGroup {
            name: CategoryGroupName::parse(kind.as_str()).unwrap(),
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

async fn member(world: &World) -> MemberId {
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
    tx.commit().await.unwrap();
    member.id
}

/// What a transaction is filed as.
#[derive(Clone, Copy)]
enum Filed {
    Nowhere,
    Under(CategoryId),
    ForGoal(CategoryId, PlannedItemId),
}

async fn insert(
    tx: &mut StoreTx,
    (account, code): (AccountId, &str),
    posted_on: Date,
    minor_units: i64,
    filed: Filed,
    pending: bool,
) -> TransactionId {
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
            buyer: None,
            notes: None,
            created_at: at(0),
        })
        .await
        .unwrap();
    let (category, goal) = match filed {
        Filed::Nowhere => return record.id,
        Filed::Under(category) => (category, None),
        Filed::ForGoal(category, goal) => (category, Some(goal)),
    };
    let split = SplitInput {
        category,
        minor_units,
        goal,
    };
    tx.replace_splits(record.id, &[split], by(None))
        .await
        .unwrap();
    record.id
}

async fn transaction(
    world: &World,
    on_account: (AccountId, &str),
    posted_on: Date,
    minor_units: i64,
    filed: Filed,
    pending: bool,
) -> TransactionId {
    let mut tx = world.store.begin().await.unwrap();
    let id = insert(&mut tx, on_account, posted_on, minor_units, filed, pending).await;
    tx.commit().await.unwrap();
    id
}

/// A posted transaction on the world's USD checking account.
async fn posted(world: &World, on: Date, minor_units: i64, filed: Filed) -> TransactionId {
    transaction(world, (world.account, "USD"), on, minor_units, filed, false).await
}

/// The month, the kind it is filed as and the amount of each line read.
async fn lines(world: &World) -> Vec<(String, Option<CategoryKind>, i64)> {
    let data = world.store.future_data(TODAY).await.unwrap();
    (data.saving.lines.iter())
        .map(|line| (line.month.to_string(), line.filed, line.minor))
        .collect()
}

fn in_may(filed: Option<CategoryKind>, minor: i64) -> (String, Option<CategoryKind>, i64) {
    ("2026-05".into(), filed, minor)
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
    assert_eq!(data.saving.lines, [], "no transaction yet");
    let about = data.saving.accounts[&world.account];
    assert_eq!(about.first_on, None, "no transaction yet");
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
    posted(&world, date(2026, 1, 10), -5_000, food).await;
    posted(&world, date(2026, 1, 9), 10_000, food).await;
    posted(&world, date(2026, 1, 9), -20_000, Filed::Nowhere).await;
    posted(&world, date(2026, 1, 9), 70_000, Filed::Nowhere).await;
    posted(&world, date(2026, 12, 31), -300, food).await;
    posted(&world, date(2027, 1, 1), 1, salary).await;

    let january = |filed, minor| ("2026-01".to_owned(), filed, minor);
    let expense = Some(CategoryKind::Expense);
    assert_eq!(
        lines(&world).await,
        [
            january(None, 70_000),
            january(None, -20_000),
            january(expense, 10_000),
            january(expense, -405_000),
            january(Some(CategoryKind::Income), 500_000),
            ("2026-12".into(), expense, -300),
        ]
    );
}

/// An account net worth doesn't count changes nothing the projection starts from, and a
/// deposit isn't there until it posts.
#[tokio::test]
async fn what_changes_no_counted_account_is_not_read() {
    let world = world().await;
    let on = date(2026, 5, 5);
    let food = Filed::Under(world.category);
    let sort = (AccountKind::Checking, LiquidityClass::Cash);
    let apart = account(&world, "USD", sort, BelongsTo::Household, false).await;
    for holder in [sisters(&world).await, apart] {
        for filed in [food, Filed::Nowhere] {
            transaction(&world, (holder, "USD"), on, -500, filed, false).await;
        }
    }
    transaction(&world, (world.account, "USD"), on, 500, food, true).await;
    assert_eq!(lines(&world).await, []);

    transaction(&world, (world.account, "USD"), on, -500, food, true).await;
    let pending = in_may(Some(CategoryKind::Expense), -500);
    assert_eq!(lines(&world).await, [pending], "a pending charge");
}

/// What left an account this month isn't in it when it closes, though no average holds it.
#[tokio::test]
async fn a_closed_account_is_read_to_its_end() {
    let world = world().await;
    let old = cash(&world, "USD").await;
    let in_january = date(2027, 1, 9);
    for holder in [old, world.account] {
        let holder = (holder, "USD");
        transaction(&world, holder, in_january, -700, Filed::Nowhere, false).await;
    }
    assert_eq!(lines(&world).await, [], "both open");

    close(&world, old).await;
    assert_eq!(lines(&world).await, [("2027-01".into(), None, -700)]);
    let accounts = world
        .store
        .future_data(TODAY)
        .await
        .unwrap()
        .saving
        .accounts;
    assert!(accounts[&old].closed, "the one closed");
    assert!(!accounts[&world.account].closed, "the one open");
}

/// Two legs of a link that stands are read whole, with what they differ by on the outflow.
#[tokio::test]
async fn a_link_is_read_with_its_other_leg() {
    let world = world().await;
    let on = date(2026, 5, 5);
    let savings = cash(&world, "USD").await;
    let food = Filed::Under(world.category);
    let outflow = posted(&world, on, -500, food).await;
    let inflow = transaction(&world, (savings, "USD"), on, 380, food, false).await;
    let by = by(Some(member(&world).await));
    let mut tx = world.store.begin().await.unwrap();
    tx.insert_transfer_link(NewTransferLink {
        outflow,
        inflow,
        by,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let legs = async || {
        let data = world.store.future_data(TODAY).await.unwrap();
        let mut legs: Vec<_> = (data.saving.lines.iter())
            .map(|line| {
                let leg = line.linked.unwrap();
                let back = leg.account
                    == if line.minor < 0 {
                        savings
                    } else {
                        world.account
                    };
                (
                    line.minor,
                    line.filed,
                    back,
                    leg.stands,
                    leg.difference_minor,
                )
            })
            .collect();
        legs.sort_unstable_by_key(|leg| leg.0);
        legs
    };
    let whole = [(-500, None, true, true, 120), (380, None, true, true, 0)];
    assert_eq!(legs().await, whole);

    let pool = world.pool().await;
    sqlx::query("UPDATE transactions SET flag_source_removed = 1 WHERE amount_minor < 0")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let expense = Some(CategoryKind::Expense);
    let broken = [
        (-500, expense, true, false, 0),
        (380, expense, true, false, 0),
    ];
    assert_eq!(legs().await, broken, "a leg taken back");
}

/// As the spending report has it, not plan versus actual, where a goal's money is on the
/// goal's own line: it left net worth.
#[tokio::test]
async fn money_spent_on_a_goal_is_read() {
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
    let spent = in_may(Some(CategoryKind::Expense), -520);
    assert_eq!(lines(&world).await, [spent]);
}

#[tokio::test]
async fn future_data_sees_each_accounts_first_transaction() {
    let world = world().await;
    let sister = sisters(&world).await;
    let nowhere = Filed::Nowhere;
    let long_ago = date(2019, 1, 1);
    transaction(&world, (sister, "USD"), long_ago, -5, nowhere, false).await;
    let checking = (world.account, "USD");
    transaction(&world, checking, date(2020, 1, 1), -5, nowhere, true).await;
    let first = async |account| {
        let data = world.store.future_data(TODAY).await.unwrap();
        data.saving.accounts[&account].first_on
    };
    assert_eq!(first(sister).await, Some(long_ago));
    assert_eq!(first(world.account).await, None, "none posted");

    posted(&world, date(2026, 11, 3), -5, nowhere).await;
    posted(&world, date(2021, 6, 7), -5, nowhere).await;
    let first = first(world.account).await;
    assert_eq!(first, Some(date(2021, 6, 7)), "however old");
}

#[tokio::test]
async fn future_data_has_the_rates_to_convert_at_today() {
    let world = world().await;
    let abroad = cash(&world, "GBP").await;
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
    posted(&world, on, -i64::MAX, food).await;
    assert!(
        matches!(
            world.store.future_data(TODAY).await,
            Err(coffer_store::StoreError::SumTooLarge)
        ),
        "one line of two charges"
    );
}
