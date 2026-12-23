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
//!            − outflows due that day, a later month's budgets all on its first day
//!            + planned income due that day, whatever `include_income` says
//!            − what goals set aside that day
//! low point  = the earliest day of the lowest cash
//! causes     = the largest of what the line lost since its last peak
//! ```
//!
//! The emergency fund is a line to compare it with, never part of it.
//!
//! It reads the pieces the forecast and free money read, so the three can't disagree: the cash,
//! emergency fund, blockers and cautions of a 3-month forecast at the same day, the shared
//! reduction, what an item still needs ([`still_needed`]) and what blocks one currency
//! ([`currency_blockers`], [`blocks_currency`]).

use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use jiff::Span;
use jiff::civil::Date;

use super::free_money::{blocks_currency, currency_blockers};
use super::lines::still_needed;
use super::reduction::{self, ItemAdjustment, is_stored_budget};
use super::{
    Caution, CurrencyTotals, ForecastError, ForecastInput, ForecastStatus, ItemInput,
    compute_forecast, money,
};
use crate::accounts::LiquidityClass;
use crate::ids::AccountId;
use crate::money::Currency;
use crate::plan::{PlanDirection, PlanSchedule, goal_need};
use causes::{Claim, causes};

mod causes;
mod types;

pub use types::{CashProjection, CurrencyProjection, LowPoint, LowPointCause, ProjectedDay};

/// How many months the projection looks ahead.
pub const PROJECTION_MONTHS: u8 = 3;

/// How many days after today planned income may already have arrived, that day included: pay due
/// on a weekend or a holiday comes a few days early.
const INCOME_SOON_DAYS: i64 = 7;

/// The days projected and what decides where an item falls in them.
struct Days {
    as_of: Date,
    dates: Vec<Date>,
    end_exclusive: Date,
    /// The first day after the last month touched: budgets count that whole month.
    budgets_until: Date,
    next_month: Date,
    /// Where income stops being due soon, exclusive.
    soon_until: Date,
    /// The accounts that count as cash: income expected anywhere else may never reach them.
    counted: BTreeSet<AccountId>,
    /// The currencies with an open cash account that counts: income in another, one held only on a
    /// card, has nowhere to land.
    income_lands_in: BTreeSet<Currency>,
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
    /// What the outflows are made of.
    claims: Vec<Claim<'a>>,
    /// The goals still setting money aside.
    goals: Vec<&'a ItemInput>,
    /// A caution for each income due soon.
    income_soon: Vec<Caution>,
}

impl<'a> Line<'a> {
    /// Takes `claim` off its day.
    fn take_off(&mut self, claim: Claim<'a>) {
        if claim.amount != 0
            && let Some(flows) = self.flows.get_mut(claim.at)
        {
            flows.outflows += claim.amount;
            self.claims.push(claim);
        }
    }
}

/// The 3-month cash projection for `input` at `input.as_of`, whatever `horizon_months` and
/// `include_income` say. `as_of` should be `input.today`: a different day keeps the forecast's
/// `as_of_not_today` caution.
///
/// # Errors
/// [`ForecastError::OutOfRange`] when a total doesn't fit in `i64`, or the window runs past the
/// calendar's end.
pub fn compute_cash_projection(input: &ForecastInput) -> Result<CashProjection, ForecastError> {
    let forecast = compute_forecast(&ForecastInput {
        horizon_months: PROJECTION_MONTHS,
        include_income: true,
        ..input.clone()
    })?;
    let counted: BTreeSet<AccountId> = forecast
        .accounts
        .iter()
        .filter(|line| line.counted)
        .map(|line| line.account)
        .collect();
    let income_lands_in = input
        .accounts
        .iter()
        .filter(|account| {
            !account.closed
                && account.liquidity == LiquidityClass::Cash
                && counted.contains(&account.id)
        })
        .map(|account| account.currency)
        .collect();
    let days = days(input.as_of, counted, income_lands_in)?;
    let lines = lines(input, &forecast.totals, &days)?;

    let in_use = forecast.totals.iter().map(|totals| totals.currency);
    let blockers = currency_blockers(forecast.blockers, input, in_use);
    // The low point says a dip, to the day.
    let mut cautions: Vec<Caution> = forecast
        .cautions
        .into_iter()
        .filter(|caution| !matches!(caution, Caution::CashDipsBelowEmergencyFund { .. }))
        .collect();
    let mut currencies = Vec::with_capacity(forecast.totals.len());
    for totals in &forecast.totals {
        let blocked = blockers
            .iter()
            .any(|blocker| blocks_currency(blocker, input, totals.currency));
        let line = lines.get(&totals.currency).filter(|_| !blocked);
        currencies.push(answer(input, totals, line, &days)?);
        cautions.extend(
            line.iter()
                .flat_map(|line| line.income_soon.iter().cloned()),
        );
    }

    let status = if currencies.iter().all(|row| row.low_point.is_none()) {
        ForecastStatus::Unavailable
    } else if blockers.is_empty() && cautions.is_empty() {
        ForecastStatus::Firm
    } else {
        ForecastStatus::Provisional
    };
    Ok(CashProjection {
        as_of: input.as_of,
        through: days
            .end_exclusive
            .yesterday()
            .map_err(|_| ForecastError::OutOfRange)?,
        status,
        currencies,
        blockers,
        cautions,
    })
}

/// The window from `as_of`.
fn days(
    as_of: Date,
    counted: BTreeSet<AccountId>,
    income_lands_in: BTreeSet<Currency>,
) -> Result<Days, ForecastError> {
    let end_exclusive = months_on(as_of, PROJECTION_MONTHS)?;
    let through = end_exclusive
        .yesterday()
        .map_err(|_| ForecastError::OutOfRange)?;
    Ok(Days {
        as_of,
        dates: iter::successors(Some(as_of), |day| day.tomorrow().ok())
            .take_while(|&day| day < end_exclusive)
            .collect(),
        end_exclusive,
        budgets_until: months_on(through.first_of_month(), 1)?,
        next_month: months_on(as_of.first_of_month(), 1)?,
        soon_until: as_of
            .checked_add(Span::new().days(INCOME_SOON_DAYS + 1))
            .map_err(|_| ForecastError::OutOfRange)?,
        counted,
        income_lands_in,
    })
}

/// `date` plus `months`, clamped to the month's end.
fn months_on(date: Date, months: u8) -> Result<Date, ForecastError> {
    date.checked_add(Span::new().months(months))
        .map_err(|_| ForecastError::OutOfRange)
}

/// What moves in each currency of `totals`. An item in a currency the forecast has no row for
/// moves nothing here either.
fn lines<'a>(
    input: &'a ForecastInput,
    totals: &[CurrencyTotals],
    days: &Days,
) -> Result<BTreeMap<Currency, Line<'a>>, ForecastError> {
    let mut lines: BTreeMap<Currency, Line<'_>> = totals
        .iter()
        .map(|totals| {
            let line = Line {
                flows: vec![Flows::default(); days.dates.len()],
                claims: Vec::new(),
                goals: Vec::new(),
                income_soon: Vec::new(),
            };
            (totals.currency, line)
        })
        .collect();
    let reduction = reduction::reduce(input, days.end_exclusive)?;
    for (item, adjustment) in input.items.iter().zip(&reduction.by_item) {
        let Some(line) = lines.get_mut(&item.amount.currency) else {
            continue;
        };
        match (item.schedule, item.direction) {
            (PlanSchedule::Goal { .. }, _) => add_goal(item, days, line),
            (_, PlanDirection::Outflow) => add_outflow(item, adjustment, days, line)?,
            (_, PlanDirection::Inflow) => add_income(item, adjustment, days, line)?,
        }
    }
    Ok(lines)
}

/// What the goal `item` has set aside by `on`, less what was spent from it: nothing once finished,
/// or for anything that isn't a goal.
fn set_aside_by(item: &ItemInput, on: Date) -> i128 {
    match item.schedule {
        PlanSchedule::Goal {
            start_on,
            due_on,
            completed: false,
        } => i128::from(goal_need(
            item.amount.minor_units,
            item.goal_spent_minor,
            start_on,
            due_on,
            on,
        )),
        PlanSchedule::Goal { .. }
        | PlanSchedule::Recurring { .. }
        | PlanSchedule::OneOff { .. } => 0,
    }
}

/// Adds what a goal sets aside each day, the first day holding all it has so far.
fn add_goal<'a>(item: &'a ItemInput, days: &Days, line: &mut Line<'a>) {
    let mut so_far = 0;
    for (&on, flows) in days.dates.iter().zip(&mut line.flows) {
        let by_then = set_aside_by(item, on);
        flows.set_aside += by_then - so_far;
        so_far = by_then;
    }
    line.goals.push(item);
}

/// Adds a recurring or one-off outflow. Each date comes off on its own day, and what earlier ones
/// still owe on the first. A budget comes off a month at a time, since when it is spent is
/// unknown: what this month still needs on the first day, a later month's on that month's first.
fn add_outflow<'a>(
    item: &'a ItemInput,
    adjustment: &ItemAdjustment,
    days: &Days,
    line: &mut Line<'a>,
) -> Result<(), ForecastError> {
    let amount = i128::from(item.amount.minor_units);
    let position = |on: Date| days.dates.partition_point(|&day| day < on);
    if is_stored_budget(item) {
        let need = still_needed(item, adjustment, days.as_of, days.budgets_until)?;
        let mut months: BTreeMap<Date, i128> = BTreeMap::new();
        for on in need.dates {
            *months.entry(on.first_of_month()).or_default() += amount;
        }
        for (first, planned) in months {
            let (at, on, amount) = if first < days.next_month {
                (0, days.as_of, planned - adjustment.reduced_by)
            } else {
                (position(first), first, planned)
            };
            line.take_off(Claim {
                at,
                on,
                amount,
                item,
            });
        }
        return Ok(());
    }
    let late = adjustment.payments.iter().filter(|payment| {
        payment.on < days.as_of && payment.paid_by.is_none() && !payment.before_history
    });
    for payment in late {
        line.take_off(Claim {
            at: 0,
            on: payment.on,
            amount: i128::from(payment.amount.minor_units),
            item,
        });
    }
    for on in still_needed(item, adjustment, days.as_of, days.end_exclusive)?.dates {
        line.take_off(Claim {
            at: position(on),
            on,
            amount,
            item,
        });
    }
    Ok(())
}

/// Adds planned income on its days, but for one expected in an account that doesn't count or in a
/// currency with no cash account to land in.
fn add_income(
    item: &ItemInput,
    adjustment: &ItemAdjustment,
    days: &Days,
    line: &mut Line<'_>,
) -> Result<(), ForecastError> {
    let uncounted = item
        .account_hint
        .is_some_and(|hint| !days.counted.contains(&hint));
    if uncounted || !days.income_lands_in.contains(&item.amount.currency) {
        return Ok(());
    }
    for on in still_needed(item, adjustment, days.as_of, days.end_exclusive)?.dates {
        let at = days.dates.partition_point(|&day| day < on);
        if let Some(flows) = line.flows.get_mut(at) {
            flows.inflows += i128::from(item.amount.minor_units);
        }
        if on < days.soon_until {
            line.income_soon.push(Caution::IncomeDueSoon {
                item: item.source,
                name: item.name.clone(),
                on,
                amount: item.amount,
            });
        }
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
    let opening = totals.cash_available.minor_units;
    let mut projected = i128::from(opening);
    let mut points = Vec::new();
    for (&on, flows) in line
        .iter()
        .flat_map(|line| days.dates.iter().zip(&line.flows))
    {
        projected += flows.inflows - flows.outflows - flows.set_aside;
        points.push(ProjectedDay {
            on,
            projected: money(projected, currency)?,
            outflows: money(flows.outflows, currency)?,
            inflows: money(flows.inflows, currency)?,
            set_aside: money(flows.set_aside, currency)?,
        });
    }
    // The first of equal days.
    let lowest = points
        .iter()
        .enumerate()
        .min_by_key(|(_, day)| day.projected.minor_units);
    let low_point = match (lowest, line) {
        (Some((at, day)), Some(line)) => Some(LowPoint {
            on: day.on,
            projected: day.projected,
            causes: causes(line, &points, at, opening)?,
        }),
        _ => None,
    };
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
