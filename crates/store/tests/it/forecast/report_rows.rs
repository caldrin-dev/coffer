//! What a report reads per transaction adds up to what it reads per month: a payment that isn't
//! part of `actual` would come out of a budget that never spent it (spec §8.9 R6).

use std::collections::BTreeMap;

use coffer_domain::accounts::{AccountKind, BelongsTo};
use coffer_domain::ids::{CategoryId, MemberId, TransferLinkId};
use coffer_domain::money::Currency;
use coffer_domain::plan::CalendarMonth;
use coffer_domain::transactions::{CategoryKind, SplitInput};
use coffer_store::NewAccount;
use jiff::civil::date;

use super::super::plan::{World, world};
use super::{Flag, cash_account};

impl World {
    /// Links the transaction of exactly `outflow` with the one of exactly `inflow`.
    async fn link(&self, outflow: i64, inflow: i64) {
        let pool = self.pool().await;
        let member = MemberId::new().to_string();
        sqlx::query(
            "INSERT INTO members (id, username, display_name, role, created_at) \
             VALUES (?, 'alice', '', 'admin', 0)",
        )
        .bind(&member)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO transfer_links (id, outflow_id, inflow_id, created_by_member, created_at) \
             SELECT ?, o.id, i.id, ?, 0 FROM transactions o, transactions i \
             WHERE o.amount_minor = ? AND i.amount_minor = ?",
        )
        .bind(TransferLinkId::new().to_string())
        .bind(&member)
        .bind(outflow)
        .bind(inflow)
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }
}

/// Every kind of row the two reads could disagree on, each of its own amount, so that the totals
/// say which one is wrong. Of October's dollars, 100,026 count in the world's category: 1; 20 of
/// a purchase in two categories; 5 back on a removed transaction; a possible duplicate of
/// 100,000; and the fee of 10 a transfer kept. Not removed or revised charges, a goal's, pending
/// ones, someone else's, or what moved.
#[tokio::test]
async fn a_reports_transactions_add_up_to_its_actuals() {
    let world = world().await;
    let (home, checking) = (world.category, world.account);
    let other = world.category_of(CategoryKind::Expense).await;
    let pay = world.category_of(CategoryKind::Income).await;
    let savings = world
        .forecast_account(NewAccount {
            kind: AccountKind::Savings,
            ..cash_account("Savings")
        })
        .await;
    let someone_elses = world
        .forecast_account(NewAccount {
            belongs_to: BelongsTo::SomeoneElse,
            include_in_net_worth: false,
            include_in_forecast: false,
            ..cash_account("Theirs")
        })
        .await;
    let usd = Currency::parse("USD").unwrap();
    let eur = Currency::parse("EUR").unwrap();
    let euros = world
        .forecast_account(NewAccount {
            currency: eur,
            ..cash_account("Euros")
        })
        .await;
    let on = date(2026, 10, 12);
    let split = |category, minor_units| SplitInput {
        category,
        minor_units,
        goal: None,
    };

    for minor_units in [-1, -400, -800, 5, -100_000, -700] {
        world.spend(checking, on, minor_units).await;
    }
    world.spend(savings, on, 690).await;
    world.spend(someone_elses, on, -6_400).await;
    world.spend(checking, date(2026, 11, 2), -2).await;
    world
        .split_transaction(checking, on, "USD", &[split(home, -20), split(other, -40)])
        .await;
    world
        .split_transaction(euros, on, "EUR", &[split(home, -3)])
        .await;
    world
        .transaction(checking, on, 9_000, Some((pay, None)), false)
        .await;
    world
        .transaction(checking, on, -3_200, Some((home, None)), true)
        .await;
    let goal = world.goal().await;
    world.spend_on_goal(checking, on, goal, -1_600).await;
    world.flag(Flag::SourceRemoved, -400).await;
    world.flag(Flag::SplitMismatch, -800).await;
    world.flag(Flag::SourceRemoved, 5).await;
    world.flag(Flag::PossibleDuplicate, -100_000).await;
    world.link(-700, 690).await;

    let from = date(2026, 10, 1);
    let data = world
        .store
        .plan_report_data(from, date(2026, 12, 1), (from, date(2026, 11, 30)))
        .await
        .unwrap();

    let mut by_month: BTreeMap<(CalendarMonth, CategoryId, Currency), i64> = BTreeMap::new();
    for row in data
        .actuals
        .iter()
        .filter(|row| row.kind == CategoryKind::Expense)
    {
        *by_month
            .entry((row.month, row.category, row.currency))
            .or_default() -= row.net_minor;
    }
    let mut by_transaction: BTreeMap<(CalendarMonth, CategoryId, Currency), i64> = BTreeMap::new();
    for row in &data.spent_transactions {
        let month = CalendarMonth::of(row.posted_on).unwrap();
        *by_transaction
            .entry((month, row.category, row.currency))
            .or_default() += row.spent_minor;
    }
    let october = CalendarMonth::of(on).unwrap();
    let expected = BTreeMap::from([
        ((october, home, usd), 100_026),
        ((october, home, eur), 3),
        ((october, other, usd), 40),
        ((october.next(), home, usd), 2),
    ]);
    assert_eq!(by_month, expected, "per month");
    assert_eq!(by_transaction, expected, "per transaction");
}
