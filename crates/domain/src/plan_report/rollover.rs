//! What each category with a budget has left over the reported months.

use std::collections::{BTreeMap, BTreeSet};

use super::{Happened, Key, MonthPaid, Pair, PlanReportInput, Planned, ReportItem, RolloverRow};
use crate::forecast::{ForecastError, money};
use crate::plan::{CalendarMonth, PlanSchedule, PlanSpending};

/// What paid bills, added up by month, category and currency.
pub(super) fn paid_by_month(bills_paid: &[MonthPaid]) -> BTreeMap<Key, i128> {
    let mut paid: BTreeMap<Key, i128> = BTreeMap::new();
    for row in bills_paid {
        *paid
            .entry((row.month, row.category, row.currency))
            .or_default() += i128::from(row.paid_minor);
    }
    paid
}

/// A line for each of `pairs` with a budget falling in `months`. A month's spending counts
/// only while a budget in the pair is running, so what came before or after it isn't
/// charged to it.
pub(super) fn rollover_rows(
    input: &PlanReportInput,
    pairs: &BTreeSet<Pair>,
    months: &[CalendarMonth],
    planned: &BTreeMap<Key, Planned>,
    actuals: &BTreeMap<Key, Happened>,
    paid: &BTreeMap<Key, i128>,
) -> Result<Vec<RolloverRow>, ForecastError> {
    let budgets: Vec<&ReportItem> = input.items.iter().filter(|item| item.active).collect();
    let mut rows = Vec::new();
    for &pair @ (category, currency) in pairs {
        let (mut budgeted, mut spent) = (0, 0);
        for &month in months {
            let key = (month, category, currency);
            budgeted += planned.get(&key).map_or(0, |plan| plan.budget);
            let running = budgets.iter().any(|item| {
                let values = item.versions.in_force(month);
                values.spending == Some(PlanSpending::Budget)
                    && (values.category, values.amount.currency) == pair
                    && runs_in(&item.schedule, month)
            });
            if !running {
                continue;
            }
            let actual = actuals.get(&key).map_or(0, |happened| happened.actual);
            spent += actual - paid.get(&key).copied().unwrap_or_default();
        }
        if budgeted > 0 {
            rows.push(RolloverRow {
                category,
                currency,
                budgeted: money(budgeted, currency)?,
                spent: money(spent, currency)?,
                rollover: money(budgeted - spent, currency)?,
            });
        }
    }
    Ok(rows)
}

/// Whether a budget on `schedule` is running in `month`: from the month of its first
/// occurrence through the month of its end date, whether or not an occurrence falls there.
fn runs_in(schedule: &PlanSchedule, month: CalendarMonth) -> bool {
    let first_day = month.first_day();
    match *schedule {
        PlanSchedule::Recurring {
            anchor_on, end_on, ..
        } => anchor_on.first_of_month() <= first_day && end_on.is_none_or(|end| first_day <= end),
        PlanSchedule::OneOff { .. } | PlanSchedule::Goal { .. } => false,
    }
}
