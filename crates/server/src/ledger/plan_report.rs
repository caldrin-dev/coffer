//! Plan versus actual (spec §6.9, §8.9 R2, R6, R21): what the store holds, turned into
//! the input of the domain's calculation.
//!
//! It needs `all` at `transactions` before anything is read, like the forecast, so there
//! is no partial answer. It writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use coffer_domain::forecast::{
    CategorySpent, ForecastError, ForecastInput, SpentTransaction, payments_read_from,
    taken_by_bills,
};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{CategoryId, PlannedItemId};
use coffer_domain::plan::{CalendarMonth, PlanSpending, validate_as_of};
use coffer_domain::plan_report::{
    GoalMonth, MonthPaid, PlanReport, PlanReportInput, ReportItem, plan_vs_actual, report_window,
};
use coffer_domain::transactions::CategoryKind;
use coffer_store::{PlanReportData, PlannedItemRecord, StoreError};
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::IntoParams;

use super::forecast::{spent_transaction, stored_items};
use super::settlements::settled_months;
use super::{Ledger, LedgerError, plan_items};

const DEFAULT_MONTHS: u8 = 3;
const MAX_MONTHS: u8 = 36;
const DEFAULT_AVERAGE_MONTHS: u8 = 3;
const MAX_AVERAGE_MONTHS: u8 = 12;

const MONTHS_OUT_OF_RANGE: &str = "months must be 1 to 36";
const AVERAGE_MONTHS_OUT_OF_RANGE: &str = "average_months must be 1 to 12";
const TOO_LARGE: &str = "the report's totals are too large to represent";

/// Which months a report covers.
#[derive(Debug, Clone, Copy, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct PlanReportQuery {
    /// The first month, written `YYYY-MM`, in the years 1970 to 2200.
    pub from: CalendarMonth,
    /// How many months to report, by default 3.
    #[param(minimum = 1, maximum = 36)]
    pub months: Option<u8>,
    /// How many calendar months each rolling average covers, ending at its row's month,
    /// by default 3.
    #[param(minimum = 1, maximum = 12)]
    pub average_months: Option<u8>,
}

impl Ledger {
    /// The report `query` asks for.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access; [`LedgerError::Invalid`] for
    /// a query out of range or totals too large to represent; storage failures.
    pub async fn plan_vs_actual(
        &self,
        actor: &Actor,
        query: PlanReportQuery,
    ) -> Result<PlanReport, LedgerError> {
        self.authorize_forecast(actor).await?;
        validate_as_of(query.from.first_day()).map_err(plan_items::invalid)?;
        let months = query.months.unwrap_or(DEFAULT_MONTHS);
        if !(1..=MAX_MONTHS).contains(&months) {
            return Err(LedgerError::Invalid(MONTHS_OUT_OF_RANGE));
        }
        let average_months = query.average_months.unwrap_or(DEFAULT_AVERAGE_MONTHS);
        if !(1..=MAX_AVERAGE_MONTHS).contains(&average_months) {
            return Err(LedgerError::Invalid(AVERAGE_MONTHS_OUT_OF_RANGE));
        }
        let today = self.today().await?;
        let (start, end_exclusive) = report_window(query.from, months, average_months)
            .map_err(|_| LedgerError::Invalid(TOO_LARGE))?;
        let data = self
            .store
            .plan_report_data(
                start,
                end_exclusive,
                payments_read_from(query.from.first_day()),
            )
            .await
            .map_err(|err| match err {
                StoreError::SumTooLarge => LedgerError::Invalid(TOO_LARGE),
                other => other.into(),
            })?;
        bills_paid(query.from, months, today, &data)
            .and_then(|paid| {
                plan_vs_actual(&input(
                    query.from,
                    months,
                    average_months,
                    today,
                    data,
                    paid,
                ))
            })
            .map_err(|_| LedgerError::Invalid(TOO_LARGE))
    }
}

/// What bills take from the spending of each of the `months` from `from` up to today's: matched
/// once a month, as the forecast on the month's last day, or today, does.
///
/// Each matching also reads the payments posted later in the report, for the refunds among
/// them: a payment refunded in a reported month paid nothing, as `actual` nets the two. They
/// can't take a bill from an earlier payment, since the oldest is matched first.
fn bills_paid(
    from: CalendarMonth,
    months: u8,
    today: Date,
    data: &PlanReportData,
) -> Result<Vec<MonthPaid>, ForecastError> {
    let active: Vec<&PlannedItemRecord> = data.items.iter().filter(|item| item.active).collect();
    // Only a payment in a category that ever had a bill can pay one, and a household's budgets
    // hold most of its transactions.
    let bill_categories: BTreeSet<CategoryId> = active
        .iter()
        .flat_map(|item| item.versions.rows())
        .filter(|version| version.values.spending != Some(PlanSpending::Budget))
        .map(|version| version.values.category)
        .collect();
    let payments: Vec<SpentTransaction> = data
        .spent_transactions
        .iter()
        .filter(|row| bill_categories.contains(&row.category))
        .map(spent_transaction)
        .collect();
    let settled = settled_months(&data.settlements);
    let this_month = CalendarMonth::of(today).map_err(|_| ForecastError::OutOfRange)?;
    let Some(through) = iter::successors(Some(from), |month| Some(month.next()))
        .take(usize::from(months))
        .take_while(|month| *month <= this_month)
        .last()
    else {
        return Ok(Vec::new());
    };
    // Today's month is as the forecast at today matches it, over all of the month's spending.
    let forecast = (through.next() >= this_month).then(|| {
        let spent = data
            .actuals
            .iter()
            .filter(|row| row.month == this_month && row.kind == CategoryKind::Expense)
            .filter(|row| bill_categories.contains(&row.category))
            .map(|row| CategorySpent {
                category: row.category,
                currency: row.currency,
                spent_minor: row.net_minor.saturating_neg(),
            })
            .collect();
        let read_from = payments_read_from(today);
        ForecastInput::to_match_bills(
            today,
            items_at(&active, today, &settled),
            spent,
            payments
                .iter()
                .filter(|row| row.posted_on >= read_from)
                .copied()
                .collect(),
            data.earliest_transaction,
        )
    });
    let record = record_months(MonthsInput {
        today,
        from,
        through,
        items: items_over(&active, months_read(from, through, today), &settled),
        spent_transactions: payments,
        // The months are reported as one, so a payment refunded in any of them paid nothing, as
        // `actual` nets the two (R6).
        refunds: RefundsUndo::AnyMonthThrough(through.first_day().last_of_month()),
        this_month: forecast,
    })?;
    Ok(record
        .taken_by_bills()?
        .into_iter()
        .map(|taken| MonthPaid {
            month: taken.month,
            category: taken.category,
            currency: taken.amount.currency,
            paid_minor: taken.amount.minor_units,
        })
        .collect())
}

/// The calculation's input. An inactive item is in it too: it plans nothing, but a goal's
/// linked splits count nowhere else, so its line has to stay.
fn input(
    from: CalendarMonth,
    months: u8,
    average_months: u8,
    today: Date,
    data: PlanReportData,
    bills_paid: Vec<MonthPaid>,
) -> PlanReportInput {
    let mut goal_spent: BTreeMap<PlannedItemId, Vec<GoalMonth>> = BTreeMap::new();
    for (goal, month) in data.goal_spent {
        goal_spent.entry(goal).or_default().push(month);
    }
    let mut settled = settled_months(&data.settlements);
    PlanReportInput {
        from,
        months,
        average_months,
        today,
        items: data
            .items
            .into_iter()
            .map(|item| ReportItem {
                goal_spent: goal_spent.remove(&item.id).unwrap_or_default(),
                settled: settled.remove(&item.id).unwrap_or_default(),
                id: item.id,
                name: item.name.as_str().to_owned(),
                versions: item.versions,
                schedule: item.schedule,
                active: item.active,
            })
            .collect(),
        actuals: data.actuals,
        bills_paid,
        uncategorized: data.uncategorized,
        not_household: data.not_household,
        moved: data.moved,
        cross_currency_links: data.cross_currency_links,
        rates: data.rates,
    }
}
