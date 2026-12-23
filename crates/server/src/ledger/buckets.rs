//! A month's buckets (money redesign §4.2, §10): what the store holds, turned into the input of
//! the domain's calculation, from the forecast's own read and input.
//!
//! It sums every account, so it needs the forecast's access, decided before anything is read. It
//! writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use coffer_domain::forecast::{
    Buckets, BucketsInput, CategorySpent, ForecastError, ForecastInput, ItemInput, LongBudget,
    SpentTransaction, compute_buckets, compute_free_money, long_budgets, long_budgets_spent,
    payments_read_from,
};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{CategoryId, PlannedItemId};
use coffer_domain::plan::{CalendarMonth, ForecastSettings, SettlementKind, validate_as_of};
use coffer_store::{BucketsData, ForecastData, MonthsSpending, PlannedItemRecord, StoreError};
use jiff::Span;
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::IntoParams;

use super::forecast::{input, spent_transaction, stored_items};
use super::settlements::settled_months;
use super::{Ledger, LedgerError, plan_items};

/// How many months before this one can be asked for.
const MONTHS_BACK: i8 = 36;

const FUTURE_MONTH: &str = "buckets are for this month or earlier";
const TOO_OLD: &str = "buckets go back 36 months from this one at most";
const TOO_LARGE: &str = "the buckets' totals are too large to represent";
const INCOMPLETE: &str = "the buckets' input was incomplete";
const NO_MONTH: &str = "today has no calendar month";

/// Which month's buckets.
#[derive(Debug, Clone, Copy, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct BucketsQuery {
    /// The month, written `YYYY-MM`: this month, the default, or one of the 36 before it.
    pub month: Option<CalendarMonth>,
}

/// Each planned item's settled months.
type Settled = BTreeMap<PlannedItemId, BTreeMap<CalendarMonth, SettlementKind>>;

impl Ledger {
    /// The buckets of `month`, by default the household's current one: at its today for that one,
    /// and at the last day of a past one, with what paid its bills through the month after.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; [`LedgerError::Invalid`] for a month
    /// after this one or too long ago, or totals too large to represent; storage failures.
    pub async fn buckets(
        &self,
        actor: &Actor,
        month: Option<CalendarMonth>,
    ) -> Result<Buckets, LedgerError> {
        self.authorize_forecast(actor).await?;
        let today = self.today().await?;
        validate_as_of(today).map_err(plan_items::invalid)?;
        let this_month = CalendarMonth::of(today).map_err(|_| LedgerError::Internal(NO_MONTH))?;
        let month = month.unwrap_or(this_month);
        if month > this_month {
            return Err(LedgerError::Invalid(FUTURE_MONTH));
        }
        let oldest = today
            .first_of_month()
            .checked_sub(Span::new().months(MONTHS_BACK))
            .unwrap_or(Date::MIN);
        if month.first_day() < oldest {
            return Err(LedgerError::Invalid(TOO_OLD));
        }
        let last_day_of = |month: CalendarMonth| month.first_day().last_of_month().min(today);
        let as_of = last_day_of(month);
        let data = self
            .store
            .buckets_data(as_of, last_day_of(month.next()), |data| {
                first_month_read(data, as_of, month)
            })
            .await
            .map_err(|err| match err {
                StoreError::SumTooLarge => LedgerError::Invalid(TOO_LARGE),
                other => other.into(),
            })?;
        answer(today, as_of, month, data).map_err(|err| match err {
            ForecastError::OutOfRange => LedgerError::Invalid(TOO_LARGE),
            // `IncompleteInput`, a mistake in what is gathered here and never the caller's, and
            // whatever else `ForecastError`, which is non-exhaustive, comes to hold.
            _ => LedgerError::Internal(INCOMPLETE),
        })
    }
}

/// The first month of the periods of the budgets that repeat less often than monthly; `None`
/// without any. A period out of range reads no more here: the calculation refuses it.
fn first_month_read(
    data: &ForecastData,
    as_of: Date,
    month: CalendarMonth,
) -> Option<CalendarMonth> {
    let items = plan_on(as_of, &data.items, &settled_months(&data.settlements));
    let first_day = long_budgets(&items, month)
        .ok()?
        .iter()
        .map(|budget| budget.period.from)
        .min()?;
    CalendarMonth::of(first_day).ok()
}

/// The stored items as a forecast from `as_of` reads them, without what goals spent.
fn plan_on(as_of: Date, items: &[PlannedItemRecord], settled: &Settled) -> Vec<ItemInput> {
    let not_settled = BTreeMap::new();
    items
        .iter()
        .flat_map(|item| {
            let settled = settled.get(&item.id).unwrap_or(&not_settled);
            stored_items(item, as_of, &BTreeMap::new(), &BTreeSet::new(), settled)
        })
        .collect()
}

fn answer(
    today: Date,
    as_of: Date,
    month: CalendarMonth,
    data: BucketsData,
) -> Result<Buckets, ForecastError> {
    let BucketsData {
        mut forecast,
        since,
    } = data;
    let months = since.map(|since| Months::new(&forecast, since));
    // As free money: its own window, and never income, whatever these say.
    let settings = ForecastSettings {
        include_income: false,
        default_horizon_months: 1,
        stale_after_days: forecast.settings.stale_after_days,
    };
    let funds = std::mem::take(&mut forecast.emergency_funds);
    let forecast = input(today, as_of, settings, funds, forecast, Vec::new());
    let long = long_budgets(&forecast.items, month)?;
    let inputs = months
        .into_iter()
        .flat_map(|months| months.inputs(&long, month, as_of));
    let long_period_spent = long_budgets_spent(&forecast.items, month, inputs)?;
    let current = as_of == today;
    let free_money = current.then(|| compute_free_money(&forecast)).transpose()?;
    compute_buckets(&BucketsInput {
        forecast,
        month,
        long_period_spent,
        free_money,
    })
}

/// What the months since the first long period began are matched with, each as the forecast on its
/// last day matches its bills. Only the categories of the budgets that repeat less often than
/// monthly are kept: bills and budgets only share spending within a category.
struct Months {
    items: Vec<PlannedItemRecord>,
    settled: Settled,
    earliest_transaction: Option<Date>,
    spending: MonthsSpending,
}

impl Months {
    fn new(data: &ForecastData, spending: MonthsSpending) -> Self {
        Self {
            items: data.items.clone(),
            settled: settled_months(&data.settlements),
            earliest_transaction: data.earliest_transaction,
            spending,
        }
    }

    /// One input per month from the first that a period of `long` holds through `month`, whose
    /// `as_of` is given.
    fn inputs(
        mut self,
        long: &[LongBudget],
        month: CalendarMonth,
        as_of: Date,
    ) -> impl Iterator<Item = ForecastInput> {
        let categories: BTreeSet<CategoryId> = long.iter().map(|budget| budget.category).collect();
        self.items.retain(|item| {
            let mut versions = item.versions.rows().iter();
            versions.any(|version| categories.contains(&version.values.category))
        });
        let mut spent: BTreeMap<CalendarMonth, Vec<CategorySpent>> = BTreeMap::new();
        for (in_month, row) in self.spending.category_spent {
            if categories.contains(&row.category) {
                spent.entry(in_month).or_default().push(CategorySpent {
                    category: row.category,
                    currency: row.currency,
                    spent_minor: row.spent_minor,
                });
            }
        }
        let payments: Vec<SpentTransaction> = self
            .spending
            .spent_transactions
            .iter()
            .filter(|row| categories.contains(&row.category))
            .map(spent_transaction)
            .collect();
        let first = long.iter().map(|budget| budget.period.from).min();
        iter::successors(first.and_then(|day| CalendarMonth::of(day).ok()), |one| {
            Some(one.next())
        })
        .take_while(move |one| *one <= month)
        .map(move |one| {
            let as_of = one.first_day().last_of_month().min(as_of);
            let read_from = payments_read_from(as_of);
            ForecastInput::to_match_bills(
                as_of,
                plan_on(as_of, &self.items, &self.settled),
                spent.remove(&one).unwrap_or_default(),
                payments
                    .iter()
                    .filter(|row| row.posted_on >= read_from)
                    .copied()
                    .collect(),
                self.earliest_transaction,
            )
        })
    }
}
