//! What a spending report reads from the store (spec §6.9): each thing it leaves out, by
//! itself.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use coffer_domain::accounts::{AccountKind, AccountName, BelongsTo, LiquidityClass};
use coffer_domain::identity::{DisplayName, Role, Username};
use coffer_domain::ids::{AccountId, CategoryId, MemberId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::spending::{CurrencySpending, SpendingBy, SpendingInput, spending};
use coffer_domain::transactions::{
    CategoryGroupName, CategoryKind, CategoryName, Description, SplitInput, TransactionOrigin,
};
use coffer_store::{
    Attribution, NewAccount, NewCategory, NewCategoryGroup, NewMember, NewTransaction,
    NewTransferLink, SpendingFilter, Store,
};
use jiff::civil::date;
use tempfile::TempDir;

use super::plan::at;

struct World {
    dir: TempDir,
    store: Store,
    account: AccountId,
}

fn by_test() -> Attribution {
    Attribution {
        member: None,
        agent: None,
        system: Some("test".into()),
        rule: None,
        at: at(0),
    }
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    let mut world = World {
        dir,
        store,
        account: AccountId::new(),
    };
    world.account = world.account_of(BelongsTo::Household).await;
    world
}

impl World {
    async fn account_of(&self, belongs_to: BelongsTo) -> AccountId {
        let counted = belongs_to == BelongsTo::Household;
        let mut tx = self.store.begin().await.unwrap();
        let record = tx
            .insert_account(NewAccount {
                id: AccountId::new(),
                name: AccountName::parse("Checking").unwrap(),
                kind: AccountKind::Checking,
                currency: Currency::parse("USD").unwrap(),
                liquidity: LiquidityClass::Cash,
                liquidity_overridden: false,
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

    async fn category(&self, kind: CategoryKind) -> CategoryId {
        let mut tx = self.store.begin().await.unwrap();
        let group = tx
            .insert_category_group(NewCategoryGroup {
                name: CategoryGroupName::parse("Home").unwrap(),
                position: None,
                created_at: at(0),
            })
            .await
            .unwrap();
        let category = tx
            .insert_category(NewCategory {
                group: group.id,
                name: CategoryName::parse("Food").unwrap(),
                kind,
                position: None,
                created_at: at(0),
            })
            .await
            .unwrap();
        tx.commit().await.unwrap();
        category.id
    }

    /// A transaction of `minor_units` in October 2026, with one split of all of it.
    async fn filed(
        &self,
        account: AccountId,
        minor_units: i64,
        category: CategoryId,
        pending: bool,
    ) -> TransactionId {
        let mut tx = self.store.begin().await.unwrap();
        let record = tx
            .insert_transaction(NewTransaction {
                origin: TransactionOrigin::Manual,
                account,
                posted_on: date(2026, 10, 5),
                transacted_on: None,
                pending,
                amount_minor: minor_units,
                currency: Currency::parse("USD").unwrap(),
                raw_description: Description::parse("Purchase").unwrap(),
                imported_payee: None,
                memo: None,
                buyer: None,
                notes: None,
                created_at: at(0),
            })
            .await
            .unwrap();
        tx.replace_splits(
            record.id,
            &[SplitInput {
                category,
                minor_units,
                goal: None,
            }],
            by_test(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        record.id
    }

    async fn plant(&self, statement: &'static str) {
        let pool = sqlx::SqlitePool::connect_with(
            sqlx::sqlite::SqliteConnectOptions::new().filename(self.dir.path().join("coffer.db")),
        )
        .await
        .unwrap();
        sqlx::query(statement).execute(&pool).await.unwrap();
    }

    /// October 2026's answer in the one currency there is, or `None` if it has none.
    async fn october(&self) -> Option<CurrencySpending> {
        let data = self
            .store
            .spending_data(
                date(2026, 10, 1),
                date(2026, 11, 1),
                SpendingFilter::default(),
            )
            .await
            .unwrap();
        spending(&SpendingInput {
            from: date(2026, 10, 1),
            to: date(2026, 10, 31),
            today: date(2026, 11, 15),
            by: SpendingBy::Category,
            monthly: false,
            limit: 50,
            splits: data.splits,
            not_household: data.not_household,
            uncategorized: data.uncategorized,
            moved: data.moved,
            cross_currency_links: data.cross_currency_links,
            rates: data.rates,
        })
        .unwrap()
        .currencies
        .pop()
    }

    /// October's spending, what is left out of it, and how many transactions make it.
    async fn spent(&self) -> (i64, i64, u32) {
        let total = self.october().await.unwrap().spending.total;
        (
            total.amount.minor_units,
            total.left_out.minor_units,
            total.count,
        )
    }
}

#[tokio::test]
async fn a_pending_transaction_is_not_read() {
    let world = world().await;
    let food = world.category(CategoryKind::Expense).await;
    world.filed(world.account, -500, food, true).await;

    assert_eq!(world.october().await, None);
}

#[tokio::test]
async fn a_transfer_category_is_neither_spending_nor_income() {
    let world = world().await;
    let sweeps = world.category(CategoryKind::Transfer).await;
    world.filed(world.account, -500, sweeps, false).await;

    assert_eq!(world.october().await, None);
}

#[tokio::test]
async fn linked_money_only_moved() {
    let world = world().await;
    let food = world.category(CategoryKind::Expense).await;
    let savings = world.account_of(BelongsTo::Household).await;
    let outflow = world.filed(world.account, -500, food, false).await;
    let inflow = world.filed(savings, 500, food, false).await;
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
        by: Attribution {
            member: Some(member.id),
            system: None,
            ..by_test()
        },
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let found = world.october().await.unwrap();

    assert_eq!(found.spending.lines.len(), 0);
    assert_eq!(
        found.moved_between_counted_accounts.money_out.minor_units,
        500
    );
    assert_eq!(
        found.moved_between_counted_accounts.money_in.minor_units,
        500
    );
}

#[tokio::test]
async fn another_persons_account_is_said_apart() {
    let world = world().await;
    let food = world.category(CategoryKind::Expense).await;
    let theirs = world.account_of(BelongsTo::SomeoneElse).await;
    world.filed(theirs, -500, food, false).await;

    let found = world.october().await.unwrap();

    assert_eq!(found.spending.lines.len(), 0);
    assert_eq!(found.not_the_households.net.minor_units, -500);
}

#[tokio::test]
async fn a_charge_the_source_removed_is_left_out() {
    let world = world().await;
    let food = world.category(CategoryKind::Expense).await;
    world.filed(world.account, -500, food, false).await;
    assert_eq!(world.spent().await, (500, 0, 1));

    world
        .plant("UPDATE transactions SET flag_source_removed = 1")
        .await;

    assert_eq!(world.spent().await, (0, 500, 0));
}

#[tokio::test]
async fn a_charge_revised_away_from_its_splits_is_left_out() {
    let world = world().await;
    let food = world.category(CategoryKind::Expense).await;
    world.filed(world.account, -500, food, false).await;

    world
        .plant("UPDATE transactions SET flag_split_mismatch = 1")
        .await;

    assert_eq!(world.spent().await, (0, 500, 0));
}
