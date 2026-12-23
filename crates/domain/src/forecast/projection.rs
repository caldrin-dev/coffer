//! The cash projection (money redesign §4.5, §10.1, §10.9): each currency's unclaimed cash day by
//! day over the next 3 months, and its low point.
//!
//! ```text
//! today      = cash available
//!            − what this month's budgets still need, since when it is spent is unknown
//!            − what bills and one-offs dated before today still owe
//!            − outflows due today
//!            − what goals have set aside by today
//! each day   = the day before
//!            − outflows due that day
//!            + planned income due that day, whatever `include_income` says
//!            − what goals set aside that day
//! low point  = the earliest day of the lowest cash
//! ```
//!
//! The emergency fund is a line to compare it with, never part of it.
//!
//! It reads the pieces the forecast and free money read, so the three can't disagree: the cash,
//! emergency fund, blockers and cautions of a 3-month forecast at the same day, the shared
//! reduction, what an item still needs ([`still_needed`]) and what blocks one currency
//! ([`blocks_currency`]).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use jiff::Span;
use jiff::civil::Date;

use super::free_money::blocks_currency;
use super::lines::still_needed;
use super::reduction::{self, ItemAdjustment, is_stored_budget};
use super::{
    Blocker, Caution, CurrencyTotals, ForecastError, ForecastInput, ForecastStatus, ItemInput,
    compute_forecast, money,
};
use crate::ids::AccountId;
use crate::money::Currency;
use crate::plan::{PlanDirection, PlanSchedule, goal_need};

mod types;

pub use types::{CashProjection, CurrencyProjection, LowPoint, LowPointCause, ProjectedDay};

/// How many months the projection looks ahead.
pub const PROJECTION_MONTHS: u8 = 3;

/// How many of the outflows due on the low point's day are named.
const MAX_CAUSES: usize = 3;

/// The days projected and what decides where an item falls in them.
struct Days {
    dates: Vec<Date>,
    end_exclusive: Date,
    next_month: Date,
    /// The accounts that count as cash: income expected anywhere else may never reach them.
    counted: BTreeSet<AccountId>,
}

/// One day's movements in one currency, in minor units.
#[derive(Clone, Default)]
struct Flows {
    outflows: i128,
    inflows: i128,
    set_aside: i128,
}

/// One currency's movements.
struct Line<'a> {
    /// One per day of [`Days::dates`].
    flows: Vec<Flows>,
    /// The outflows due after the first day, by that day's position.
    due: Vec<(usize, &'a ItemInput)>,
}

/// The 3-month cash projection for `input` at `input.as_of`, whatever `horizon_months` and
/// `include_income` say. `as_of` should be `input.today`: a different day keeps the forecast's
/// `as_of_not_today` caution.
///
/// # Errors
/// [`ForecastError::OutOfRange`] when a total doesn't fit in `i64`, or the window runs past the
/// calendar's end.
pub fn compute_cash_projection(input: &ForecastInput) -> Result<CashProjection, ForecastError> {
    let as_of = input.as_of;
    let end_exclusive = months_on(as_of, PROJECTION_MONTHS)?;
    let through = end_exclusive
        .yesterday()
        .map_err(|_| ForecastError::OutOfRange)?;
    let forecast = compute_forecast(&ForecastInput {
        horizon_months: PROJECTION_MONTHS,
        include_income: true,
        ..input.clone()
    })?;
    let days = Days {
        dates: iter::successors(Some(as_of), |day| day.tomorrow().ok())
            .take_while(|&day| day < end_exclusive)
            .collect(),
        end_exclusive,
        next_month: months_on(as_of.first_of_month(), 1)?,
        counted: forecast
            .accounts
            .iter()
            .filter(|line| line.counted)
            .map(|line| line.account)
            .collect(),
    };

    let mut lines: BTreeMap<Currency, Line<'_>> = forecast
        .totals
        .iter()
        .map(|totals| {
            let line = Line {
                flows: vec![Flows::default(); days.dates.len()],
                due: Vec::new(),
            };
            (totals.currency, line)
        })
        .collect();
    let reduction = reduction::reduce(input, end_exclusive)?;
    for (item, adjustment) in input.items.iter().zip(&reduction.by_item) {
        // The forecast's window holds this one, so an item in a currency it has no row for
        // moves nothing here either.
        if let Some(line) = lines.get_mut(&item.amount.currency) {
            add(item, adjustment, &days, line)?;
        }
    }

    let mut currencies = Vec::with_capacity(forecast.totals.len());
    for totals in &forecast.totals {
        let blocked = forecast
            .blockers
            .iter()
            .any(|blocker| blocks_currency(blocker, input, totals.currency));
        let line = lines.get(&totals.currency).filter(|_| !blocked);
        currencies.push(answer(input, totals, line, &days)?);
    }

    let blockers: Vec<Blocker> = forecast
        .blockers
        .into_iter()
        .filter(|blocker| !matches!(blocker, Blocker::MixedCurrencies { .. }))
        .collect();
    // The low point says it, to the day.
    let cautions: Vec<Caution> = forecast
        .cautions
        .into_iter()
        .filter(|caution| !matches!(caution, Caution::CashDipsBelowEmergencyFund { .. }))
        .collect();
    let status = if currencies.iter().all(|row| row.low_point.is_none()) {
        ForecastStatus::Unavailable
    } else if blockers.is_empty() && cautions.is_empty() {
        ForecastStatus::Firm
    } else {
        ForecastStatus::Provisional
    };
    Ok(CashProjection {
        as_of,
        through,
        status,
        currencies,
        blockers,
        cautions,
    })
}

/// `date` plus `months`, clamped to the month's end.
fn months_on(date: Date, months: u8) -> Result<Date, ForecastError> {
    date.checked_add(Span::new().months(months))
        .map_err(|_| ForecastError::OutOfRange)
}

/// Adds what `item` moves on each day to its currency's `line`.
fn add<'a>(
    item: &'a ItemInput,
    adjustment: &ItemAdjustment,
    days: &Days,
    line: &mut Line<'a>,
) -> Result<(), ForecastError> {
    match item.schedule {
        PlanSchedule::Goal {
            completed: true, ..
        } => Ok(()),
        PlanSchedule::Goal {
            start_on, due_on, ..
        } => {
            let mut so_far = 0;
            for (&on, flows) in days.dates.iter().zip(&mut line.flows) {
                let by_then = i128::from(goal_need(
                    item.amount.minor_units,
                    item.goal_spent_minor,
                    start_on,
                    due_on,
                    on,
                ));
                flows.set_aside += by_then - so_far;
                so_far = by_then;
            }
            Ok(())
        }
        PlanSchedule::Recurring { .. } | PlanSchedule::OneOff { .. } => {
            add_dated(item, adjustment, days, line)
        }
    }
}

/// Adds a recurring or one-off item: each occurrence on its own day, but for a budget's this
/// month, whose remainder comes off the first day with what earlier bills still owe.
fn add_dated<'a>(
    item: &'a ItemInput,
    adjustment: &ItemAdjustment,
    days: &Days,
    line: &mut Line<'a>,
) -> Result<(), ForecastError> {
    let outflow = item.direction == PlanDirection::Outflow;
    let uncounted_inflow = !outflow
        && item
            .account_hint
            .is_some_and(|hint| !days.counted.contains(&hint));
    if uncounted_inflow {
        return Ok(());
    }
    let amount = i128::from(item.amount.minor_units);
    let budget = is_stored_budget(item);
    let as_of = days.dates.first().copied().unwrap_or(days.end_exclusive);
    let need = still_needed(item, adjustment, as_of, days.end_exclusive)?;
    for on in need.dates {
        let at = if budget && on < days.next_month {
            0
        } else {
            days.dates.partition_point(|&day| day < on)
        };
        let Some(flows) = line.flows.get_mut(at) else {
            continue;
        };
        if outflow {
            flows.outflows += amount;
            if at > 0 {
                line.due.push((at, item));
            }
        } else {
            flows.inflows += amount;
        }
    }
    if outflow && let Some(today) = line.flows.first_mut() {
        today.outflows += adjustment.unpaid - adjustment.reduced_by;
    }
    Ok(())
}

/// One currency's answer: its days added up from the cash available and the low point among
/// them, or neither without a `line`.
fn answer(
    input: &ForecastInput,
    totals: &CurrencyTotals,
    line: Option<&Line<'_>>,
    days: &Days,
) -> Result<CurrencyProjection, ForecastError> {
    let currency = totals.currency;
    let mut projected = i128::from(totals.cash_available.minor_units);
    let mut points = Vec::new();
    // The lowest day's position and cash.
    let mut lowest: Option<(usize, i128)> = None;
    for (at, (&on, flows)) in line
        .iter()
        .flat_map(|line| days.dates.iter().zip(&line.flows))
        .enumerate()
    {
        projected += flows.inflows - flows.outflows - flows.set_aside;
        points.push(ProjectedDay {
            on,
            projected: money(projected, currency)?,
            outflows: money(flows.outflows, currency)?,
            inflows: money(flows.inflows, currency)?,
            set_aside: money(flows.set_aside, currency)?,
        });
        if lowest.is_none_or(|(_, least)| projected < least) {
            lowest = Some((at, projected));
        }
    }
    let low_point = lowest.and_then(|(at, _)| {
        let point = points.get(at)?;
        Some(LowPoint {
            on: point.on,
            projected: point.projected,
            causes: line.map_or_else(Vec::new, |line| causes(line, at)),
        })
    });
    let has_target = input.emergency_funds.contains_key(&currency);
    Ok(CurrencyProjection {
        currency,
        emergency_fund_target: totals.emergency_fund,
        dips_into_emergency_fund: has_target
            && low_point
                .as_ref()
                .is_some_and(|low| low.projected.minor_units < totals.emergency_fund.minor_units),
        days: points,
        low_point,
    })
}

/// The outflows due on the day at `at`, largest first and in input order when equal, at most
/// [`MAX_CAUSES`].
fn causes(line: &Line<'_>, at: usize) -> Vec<LowPointCause> {
    let mut due: Vec<&ItemInput> = line
        .due
        .iter()
        .filter(|&&(day, _)| day == at)
        .map(|&(_, item)| item)
        .collect();
    due.sort_by_key(|item| Reverse(item.amount.minor_units));
    due.into_iter()
        .take(MAX_CAUSES)
        .map(|item| LowPointCause {
            source: item.source,
            name: item.name.clone(),
            amount: item.amount,
        })
        .collect()
}
