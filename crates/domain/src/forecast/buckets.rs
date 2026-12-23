//! A month's buckets (money redesign §4.2, §10): for every bill, budget and goal, what was
//! planned, what was spent, what is left and what is over.
//!
//! It reads the forecast's pieces rather than copying them: what paid a bill and what spending
//! takes off a budget come from the shared reduction, what a goal has set aside from free money,
//! and what makes the numbers doubtful from the forecast at the same day. So what is left this
//! month is what free money says the plan still needs, but for two things. A bill still unpaid
//! from last month is in last month's buckets, with a caution in this month's. And a budget that
//! repeats less often than monthly reads its category's spending over its whole period, the
//! purchases another budget of the category counts included.
//!
//! A past month is read on its last day. A payment posted later may pay one of its bills, and
//! changes nothing else in it.

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::bills_paid::occurrences_paid;
use super::free_money::{self, set_aside};
use super::reduction::{ItemAdjustment, is_stored_budget, reduce};
use super::{
    Blocker, Caution, ForecastError, ForecastInput, ForecastStatus, FreeMoney, ItemInput,
    LineSource, compute_forecast, count, money, months_after,
};
use crate::ids::PlannedItemId;
use crate::money::{Currency, Money};
use crate::plan::{
    CalendarMonth, PlanDirection, PlanSchedule, PlanTier, SettlementKind, goal_remaining,
};

mod pace;
mod period;
mod types;

pub use pace::Pace;
pub use period::{BucketPeriod, LongBudget, long_budgets};
pub use types::{
    Bucket, BucketKind, BucketTotals, Buckets, BucketsInput, EmergencyFundBucket, GoalBucket,
    PeriodSpent,
};

/// Running amounts, in minor units.
#[derive(Clone, Copy, Default)]
struct Amounts {
    planned: i128,
    spent: i128,
    left: i128,
    over: i128,
}

/// Computes the buckets of `input.month`.
///
/// # Errors
/// [`ForecastError::IncompleteInput`] when `input.forecast` is not at the household's today, or a
/// past month's last day, in `input.month`, or when a budget of
/// [`long_budgets`] has no [`PeriodSpent`]; [`ForecastError::OutOfRange`] when a total doesn't fit
/// in `i64`.
pub fn compute_buckets(input: &BucketsInput) -> Result<Buckets, ForecastError> {
    let BucketsInput {
        forecast, month, ..
    } = input;
    let (as_of, month) = (forecast.as_of, *month);
    if CalendarMonth::of(as_of) != Ok(month) || as_of != as_of.last_of_month().min(forecast.today) {
        return Err(ForecastError::IncompleteInput);
    }
    let current = CalendarMonth::of(forecast.today) == Ok(month);
    let free_money = input.free_money.as_ref().filter(|_| current);

    let reduction = reduce(forecast, months_after(as_of, 1), as_of)?;
    let mut buckets = Vec::new();
    let mut goals = Vec::new();
    for (item, adjustment) in forecast.items.iter().zip(&reduction.by_item) {
        let LineSource::PlannedItem { id } = item.source else {
            continue;
        };
        if item.direction != PlanDirection::Outflow || !item.in_force.contains_month(month) {
            continue;
        }
        if let PlanSchedule::Goal {
            start_on,
            due_on,
            completed,
        } = item.schedule
        {
            goals.push(goal_bucket(id, item, start_on, due_on, completed, as_of));
        } else {
            buckets.extend(bucket(id, item, adjustment, input, current)?);
        }
    }
    buckets.sort_by(|one, other| {
        (order_of(one.tier), &one.name, one.item).cmp(&(
            order_of(other.tier),
            &other.name,
            other.item,
        ))
    });
    goals.sort_by(|one, other| (&one.name, one.item).cmp(&(&other.name, other.item)));

    let (status, blockers, cautions) = doubts(forecast, free_money, current)?;
    Ok(Buckets {
        month,
        as_of,
        current,
        totals: totals(&buckets, free_money)?,
        buckets,
        goals,
        emergency_funds: free_money.map(emergency_funds),
        status,
        blockers,
        cautions,
    })
}

fn order_of(tier: PlanTier) -> u8 {
    match tier {
        PlanTier::MustPay => 0,
        PlanTier::Essentials => 1,
        PlanTier::Flexible => 2,
        PlanTier::SavingToward => 3,
    }
}

/// The bucket of `item`, a stored outflow that is no goal, or `None` when nothing of it falls in
/// the month.
fn bucket(
    id: PlannedItemId,
    item: &ItemInput,
    adjustment: &ItemAdjustment,
    input: &BucketsInput,
    current: bool,
) -> Result<Option<Bucket>, ForecastError> {
    let currency = item.amount.currency;
    let budget = is_stored_budget(item);
    let period = if period::is_long_budget(item) {
        let Some(period) = period::period_of(item, input.month)? else {
            return Ok(None);
        };
        Some(period)
    } else {
        None
    };
    let amounts = if let Some(period) = period {
        used_up(
            i128::from(item.amount.minor_units),
            spent_over(period, id, item, input)?,
        )
    } else {
        let occurrences = count(&item.occurrences_in(input.month))?;
        if occurrences == 0 {
            return Ok(None);
        }
        if budget {
            used_up(
                i128::from(item.amount.minor_units) * i128::from(occurrences),
                adjustment.reduced_by + adjustment.beyond_plan,
            )
        } else {
            paid(item, adjustment, input.month)
        }
    };
    let pace = if current && budget && period.is_none() {
        pace::pace(input.forecast.as_of, amounts.planned, amounts.spent)
    } else {
        None
    };
    Ok(Some(Bucket {
        item: id,
        name: item.name.clone(),
        // One without a tier counts as must pay in free money too.
        tier: item.tier.unwrap_or(PlanTier::MustPay),
        kind: match item.schedule {
            PlanSchedule::Recurring { .. } if budget => BucketKind::Budget,
            PlanSchedule::Recurring { .. } => BucketKind::Bill,
            PlanSchedule::OneOff { .. } | PlanSchedule::Goal { .. } => BucketKind::OneOff,
        },
        category: item.category.ok_or(ForecastError::IncompleteInput)?,
        effective_from: item.in_force.from,
        planned: money(amounts.planned, currency)?,
        spent: money(amounts.spent, currency)?,
        left: money(amounts.left, currency)?,
        over: money(amounts.over, currency)?,
        period,
        pace,
    }))
}

/// A budget's amounts: its category's spending uses it up.
fn used_up(planned: i128, spent: i128) -> Amounts {
    Amounts {
        planned,
        spent,
        left: (planned - spent).max(0),
        over: (spent - planned).max(0),
    }
}

/// The amounts of a bill or a one-off in `month`: each occurrence is paid, settled or still needed
/// on its own.
fn paid(item: &ItemInput, adjustment: &ItemAdjustment, month: CalendarMonth) -> Amounts {
    let mut amounts = Amounts::default();
    for occurrence in occurrences_paid(item, adjustment, month) {
        let planned = i128::from(occurrence.planned.minor_units);
        amounts.planned += planned;
        match (occurrence.settled, occurrence.paid) {
            (Some(SettlementKind::Paid), _) => amounts.spent += planned,
            (Some(SettlementKind::Skipped), _) => {}
            (None, Some(paid)) => {
                amounts.spent += i128::from(paid.amount.minor_units);
                amounts.over += i128::from(paid.difference.minor_units).max(0);
            }
            (None, None) => amounts.left += planned,
        }
    }
    amounts
}

/// What the category of `item`, a budget with a `period` of its own, spent over it, less what
/// bills took of that, as they take it from a month's budgets.
fn spent_over(
    period: BucketPeriod,
    id: PlannedItemId,
    item: &ItemInput,
    input: &BucketsInput,
) -> Result<i128, ForecastError> {
    let found = input
        .long_period_spent
        .iter()
        .find(|row| row.item == id)
        .ok_or(ForecastError::IncompleteInput)?;
    let bills: i128 = found
        .taken_by_bills
        .iter()
        .filter(|row| {
            Some(row.category) == item.category
                && row.amount.currency == item.amount.currency
                && row.month.first_day() >= period.from
                && row.month <= input.month
        })
        .map(|row| i128::from(row.amount.minor_units))
        .sum();
    Ok((i128::from(found.category_spent_minor) - bills).max(0))
}

fn goal_bucket(
    id: PlannedItemId,
    item: &ItemInput,
    start_on: Date,
    due_on: Date,
    completed: bool,
    as_of: Date,
) -> GoalBucket {
    let minor = |minor_units: i64| Money {
        minor_units,
        currency: item.amount.currency,
    };
    GoalBucket {
        item: id,
        name: item.name.clone(),
        target: item.amount,
        start_on,
        due_on,
        completed,
        set_aside: minor(set_aside(item, as_of)),
        spent: minor(item.goal_spent_minor.max(0)),
        remaining: minor(goal_remaining(
            item.amount.minor_units,
            item.goal_spent_minor,
        )),
    }
}

/// `buckets` added up per currency, with every currency free money answers for.
fn totals(
    buckets: &[Bucket],
    free_money: Option<&FreeMoney>,
) -> Result<Vec<BucketTotals>, ForecastError> {
    let mut rows: BTreeMap<Currency, (Amounts, Option<Money>)> = BTreeMap::new();
    for free in free_money.iter().flat_map(|free| &free.currencies) {
        rows.entry(free.currency).or_default().1 = free.free_money;
    }
    for bucket in buckets {
        let (sum, _) = rows.entry(bucket.planned.currency).or_default();
        sum.planned += i128::from(bucket.planned.minor_units);
        sum.spent += i128::from(bucket.spent.minor_units);
        sum.left += i128::from(bucket.left.minor_units);
        sum.over += i128::from(bucket.over.minor_units);
    }
    rows.into_iter()
        .map(|(currency, (sum, free_money))| {
            Ok(BucketTotals {
                currency,
                planned: money(sum.planned, currency)?,
                spent: money(sum.spent, currency)?,
                left: money(sum.left, currency)?,
                over: money(sum.over, currency)?,
                free_money,
            })
        })
        .collect()
}

fn emergency_funds(free_money: &FreeMoney) -> Vec<EmergencyFundBucket> {
    free_money
        .currencies
        .iter()
        .map(|row| EmergencyFundBucket {
            currency: row.currency,
            target: row.emergency_fund.map(|_| row.emergency_fund_target),
            held: row.emergency_fund_held,
        })
        .collect()
}

/// How far to trust the month: what free money says of it, or for a past month the forecast on
/// its last day by the same rules, without what is only about today or the emergency fund.
fn doubts(
    input: &ForecastInput,
    free_money: Option<&FreeMoney>,
    current: bool,
) -> Result<(ForecastStatus, Vec<Blocker>, Vec<Caution>), ForecastError> {
    if let Some(free) = free_money {
        return Ok((free.status, free.blockers.clone(), free.cautions.clone()));
    }
    let forecast = compute_forecast(&ForecastInput {
        horizon_months: 1,
        include_income: false,
        ..input.clone()
    })?;
    let any_number = forecast
        .totals
        .iter()
        .any(|row| free_money::has_number(input, &forecast.blockers, row.currency));
    let blockers = free_money::blockers_apart(forecast.blockers);
    let mut cautions = forecast.cautions;
    if !current {
        cautions.retain(|caution| {
            !matches!(
                caution,
                Caution::AsOfNotToday { .. }
                    | Caution::EmergencyFundNotSet { .. }
                    | Caution::EmergencyFundMonthsIsZero { .. }
            )
        });
    }
    let status = free_money::status(any_number, &blockers, &cautions);
    Ok((status, blockers, cautions))
}
