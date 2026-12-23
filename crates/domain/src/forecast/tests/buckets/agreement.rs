//! A month's buckets agree with free money and with plan versus actual.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::date;
use proptest::{prop_assert_eq, proptest};

use super::super::bills_paid::taken_this_month;
use super::super::properties::input;
use super::super::{currency, paid_on, usd};
use super::{LAST_OF_OCTOBER, TODAY, figures, food_budget, gathered, month, named, rent_from};
use crate::forecast::reduction::{is_stored_budget, pool_key};
use crate::forecast::{
    BucketKind, BucketsInput, Caution, ForecastInput, ItemInput, LineSource, compute_buckets,
    compute_free_money, long_budgets,
};
use crate::fx::RateBook;
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::Currency;
use crate::plan::{PlanDirection, PlanValues, PlanVersion, PlanVersions};
use crate::plan_report::{MonthActual, MonthPaid, PlanReportInput, ReportItem, plan_vs_actual};
use crate::transactions::CategoryKind;

/// Rent of 1,000 paid and 300 of food, in one category: the budget spent 300 in both.
#[test]
fn buckets_and_plan_vs_actual_agree_on_a_shared_category() {
    let shared = CategoryId::new();
    let items = vec![
        rent_from(date(2026, 10, 5), shared),
        food_budget(400, shared),
    ];
    let rows = [
        paid_on(shared, usd(1_000), date(2026, 10, 5)),
        paid_on(shared, usd(300), date(2026, 10, 12)),
    ];
    let input = gathered(LAST_OF_OCTOBER, items.clone(), &rows);
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(figures(&answer, "Rent"), [1_000, 1_000, 0, 0]);
    assert_eq!(figures(&answer, "Groceries"), [400, 300, 100, 0]);

    let report = plan_vs_actual(&PlanReportInput {
        from: input.month,
        months: 1,
        average_months: 1,
        today: TODAY,
        items: items.iter().map(reported).collect(),
        actuals: vec![MonthActual {
            month: input.month,
            category: shared,
            kind: CategoryKind::Expense,
            currency: currency("USD"),
            net_minor: -1_300,
            left_out_minor: 0,
            possible_duplicate_minor: 0,
        }],
        bills_paid: input
            .months
            .unwrap()
            .taken_by_bills()
            .unwrap()
            .into_iter()
            .map(|taken| MonthPaid {
                month: taken.month,
                category: taken.category,
                currency: taken.amount.currency,
                paid_minor: taken.amount.minor_units,
            })
            .collect(),
        uncategorized: Vec::new(),
        not_household: Vec::new(),
        moved: Vec::new(),
        cross_currency_links: Vec::new(),
        rates: RateBook::default(),
    })
    .unwrap();
    let [rollover] = report.rollovers.as_slice() else {
        panic!("expected one rollover");
    };
    let groceries = named(&answer, "Groceries");
    assert_eq!(
        (rollover.budgeted, rollover.spent, rollover.rollover),
        (groceries.planned, groceries.spent, groceries.left)
    );
}

fn reported(item: &ItemInput) -> ReportItem {
    let LineSource::PlannedItem { id } = item.source else {
        panic!("a stored item");
    };
    ReportItem {
        id,
        name: item.name.clone(),
        versions: PlanVersions::new(vec![PlanVersion {
            seq: 1,
            effective_from: month(date(2026, 1, 1)),
            written_on: date(2026, 1, 1),
            values: PlanValues {
                amount: item.amount,
                direction: item.direction,
                category: item.category.unwrap(),
                spending: item.spending,
                tier: item.tier,
            },
        }])
        .unwrap(),
        schedule: item.schedule,
        active: true,
        goal_spent: Vec::new(),
        settled: BTreeMap::new(),
    }
}

proptest! {
    /// What the buckets have left, with last month's unpaid bills, is what free money says the
    /// plan still needs this month, and goals hold back the same. Each budget purchase is on one
    /// budget. Budgets with a period of their own are left out: free money only sees this month.
    #[test]
    fn it_agrees_with_free_money(generated in input()) {
        let in_month = month(generated.as_of);
        let long: BTreeSet<PlannedItemId> = long_budgets(&generated.items, in_month)
            .unwrap()
            .iter()
            .map(|long| long.item)
            .collect();
        let mut forecast = ForecastInput { today: generated.as_of, ..generated };
        forecast.items.retain(|item| {
            matches!(item.source, LineSource::PlannedItem { id } if !long.contains(&id))
        });
        let free = compute_free_money(&forecast).unwrap();
        let answer = compute_buckets(&BucketsInput {
            month: in_month,
            months: None,
            free_money: Some(free.clone()),
            forecast: forecast.clone(),
        })
        .unwrap();

        prop_assert_eq!(answer.status, free.status);
        for row in &free.currencies {
            let last_month: i64 = free
                .cautions
                .iter()
                .filter_map(|caution| match caution {
                    Caution::BillUnpaidLastMonth { amount, .. } => Some(*amount),
                    _ => None,
                })
                .filter(|amount| amount.currency == row.currency)
                .map(|amount| amount.minor_units)
                .sum();
            let totals = answer
                .totals
                .iter()
                .find(|totals| totals.currency == row.currency)
                .unwrap();
            let need = row.still_need;
            prop_assert_eq!(
                totals.left.minor_units + last_month,
                need.must_pay_this_month.minor_units
                    + need.essentials.minor_units
                    + need.flexible.minor_units
            );
            prop_assert_eq!(totals.free_money, row.free_money);
            let set_aside: i64 = answer
                .goals
                .iter()
                .map(|goal| goal.set_aside)
                .filter(|money| money.currency == row.currency)
                .map(|money| money.minor_units)
                .sum();
            prop_assert_eq!(set_aside, row.set_aside.minor_units);
        }

        let mut pools: BTreeMap<(CategoryId, Currency), i64> = BTreeMap::new();
        for row in &forecast.category_spent {
            *pools.entry((row.category, row.currency)).or_default() += row.spent_minor;
        }
        for row in &taken_this_month(&forecast) {
            *pools.entry((row.category, row.amount.currency)).or_default() -=
                row.amount.minor_units;
        }
        for (&key, &pool) in &pools {
            let budgeted = forecast.items.iter().any(|item| {
                pool_key(item) == Some(key)
                    && is_stored_budget(item)
                    && !item.occurrences_in(in_month).is_empty()
            });
            let spent: i64 = answer
                .buckets
                .iter()
                .filter(|bucket| bucket.kind == BucketKind::Budget)
                .filter(|bucket| (bucket.category, bucket.spent.currency) == key)
                .map(|bucket| bucket.spent.minor_units)
                .sum();
            prop_assert_eq!(spent, if budgeted { pool.max(0) } else { 0 });
        }
        let outflows = forecast.items.iter().filter(|item| {
            item.direction == PlanDirection::Outflow && !item.occurrences_in(in_month).is_empty()
        });
        prop_assert_eq!(answer.buckets.len(), outflows.count());
    }
}
