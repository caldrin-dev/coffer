//! What a plan versus actual report reads (spec §6.9), gathered in one read transaction so
//! that a sync committing midway can't split it.

use coffer_domain::fx::RateBook;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Currency;
use coffer_domain::plan::CalendarMonth;
use coffer_domain::plan_report::{
    GoalMonth, MonthActual, MonthMoved, MonthNotHousehold, MonthUncategorized,
};
use coffer_domain::transfer_rate::CrossCurrencyLink;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;

use crate::convert::{parsed, text};
use crate::forecast::{SpentTransactionRow, earliest_transaction, spent_transaction_from_row};
use crate::planned_items::read_all as read_planned_items;
use crate::settlements;
use crate::spending_sql::{
    adds_to_category, count, counts_against_goal, duplicate_lowering, duplicate_raising,
    left_out_of_category, not_the_households, spendable, splits_hold, summed, the_households,
    uncategorized, without_splits,
};
use crate::transfer_links::{
    after_moved, both_counted_when_posted, counted_when_posted, link_amount, link_legs,
    link_stands, moved_minor,
};
use crate::transfer_rates;
use crate::{PlannedItemRecord, SettlementRecord, Store, StoreError};

/// Everything a plan versus actual report reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanReportData {
    /// Every cover made for the month of the last day of `payments` or an earlier one, ordered by
    /// month and id.
    pub covers: Vec<crate::CoverRecord>,
    /// Every planned item, inactive ones too, ordered by id.
    pub items: Vec<PlannedItemRecord>,
    /// Every settlement, ordered by item and month.
    pub settlements: Vec<SettlementRecord>,
    /// Per month, category and currency, ordered by them.
    pub actuals: Vec<MonthActual>,
    /// What each transaction spent in each category, by the rules of `actuals`, over the days
    /// asked for, ordered by date and id: what can have paid a bill.
    pub spent_transactions: Vec<SpentTransactionRow>,
    /// The first posted transaction on any of the household's accounts, through `to_exclusive`.
    pub earliest_transaction: Option<Date>,
    /// Per goal, month and currency, ordered by them.
    pub goal_spent: Vec<(PlannedItemId, GoalMonth)>,
    /// Per month and currency, ordered by them.
    pub uncategorized: Vec<MonthUncategorized>,
    /// Per month and currency, ordered by them.
    pub not_household: Vec<MonthNotHousehold>,
    /// Per month and currency, ordered by them.
    pub moved: Vec<MonthMoved>,
    /// The links that were between counted accounts in two currencies with a leg in the
    /// window, ordered by id.
    pub cross_currency_links: Vec<CrossCurrencyLink>,
    /// The rates to compare their legs at.
    pub rates: RateBook,
}

/// What a report takes as actual: posted splits in the window on any of the household's
/// accounts, counted or not, since it says what happened rather than what a balance shows.
/// A goal's are on its own line.
const REPORT_ACTUALS: &str = concat!(
    "SELECT substr(t.posted_on, 1, 7) AS month, s.category_id AS category, c.kind AS kind, \
     t.currency AS currency, \
     COALESCE(SUM(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE NOT ",
    left_out_of_category!(),
    "), 0) AS net_minor, \
     COALESCE(ABS(SUM(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE ",
    left_out_of_category!(),
    ")), 0) AS left_out_minor, \
     COALESCE(ABS(SUM(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE ",
    duplicate_raising!(),
    ")), 0) AS possible_duplicate_minor, \
     COALESCE(ABS(SUM(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE ",
    duplicate_lowering!(),
    ")), 0) AS possible_duplicate_lowering_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN transactions t ON t.id = s.transaction_id \
     JOIN accounts a ON a.id = t.account_id \
     WHERE s.goal_id IS NULL AND t.pending = 0 AND t.posted_on >= ?1 AND t.posted_on < ?2 \
     AND ",
    the_households!(),
    " GROUP BY month, s.category_id, c.kind, t.currency \
     ORDER BY month, s.category_id, t.currency"
);

/// The spending of [`REPORT_ACTUALS`] per transaction, by the same rules: what can have paid a
/// bill in it. The forecast's own read leaves out what no balance shows yet and accounts out of
/// its cash, so a bill paid there would stay in `actual` with nothing to say it paid a bill.
const REPORT_SPENT_TRANSACTIONS: &str = concat!(
    "SELECT t.id AS id, s.category_id AS category, t.currency AS currency, \
     t.posted_on AS posted_on, t.flag_possible_duplicate AS possible_duplicate, -SUM(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") AS spent_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN transactions t ON t.id = s.transaction_id \
     JOIN accounts a ON a.id = t.account_id \
     WHERE s.goal_id IS NULL AND t.pending = 0 AND t.posted_on >= ?1 AND t.posted_on < ?2 \
     AND c.kind = 'expense' AND NOT ",
    left_out_of_category!(),
    " AND ",
    the_households!(),
    " GROUP BY t.id, s.category_id, t.currency HAVING spent_minor <> 0 \
     ORDER BY t.posted_on, t.id, s.category_id"
);

/// What [`REPORT_ACTUALS`] leaves out for being on an account that isn't the household's, by
/// month: [`not_the_households`].
const REPORT_NOT_HOUSEHOLD: &str = concat!(
    "SELECT substr(t.posted_on, 1, 7) AS month, t.currency AS currency, \
     SUM(s.minor_units) AS net_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN transactions t ON t.id = s.transaction_id \
     JOIN accounts a ON a.id = t.account_id \
     WHERE t.pending = 0 AND t.posted_on >= ?1 AND t.posted_on < ?2 AND ",
    not_the_households!(),
    " GROUP BY month, t.currency ORDER BY month, t.currency"
);

/// What [`REPORT_ACTUALS`] leaves out for being one movement, by month: what moved of every
/// posted leg, whatever it is filed as.
const REPORT_MOVED: &str = concat!(
    "SELECT substr(t.posted_on, 1, 7) AS month, t.currency AS currency, \
     COALESCE(SUM(",
    moved_minor!(both_counted_when_posted),
    ") FILTER (WHERE t.amount_minor < 0), 0) AS out_minor, \
     COALESCE(SUM(",
    moved_minor!(both_counted_when_posted),
    ") FILTER (WHERE t.amount_minor > 0), 0) AS in_minor \
     FROM transactions t \
     WHERE t.pending = 0 AND t.posted_on >= ?1 AND t.posted_on < ?2 AND ",
    moved_minor!(both_counted_when_posted),
    " > 0 GROUP BY month, t.currency ORDER BY month, t.currency"
);

/// What is linked to each goal by month and currency, on any account: `expense` splits only, as in
/// [`GOAL_SPENT`]. A charge that moved is left out as one the flags keep out is. A refund that
/// moved was never a refund, so it just isn't counted, and `left_out` stays charges only. A
/// refund that counts and may be a copy is said as in [`REPORT_ACTUALS`].
const REPORT_GOAL_SPENT: &str = concat!(
    "SELECT s.goal_id AS goal, substr(t.posted_on, 1, 7) AS month, t.currency AS currency, \
     COALESCE(-SUM(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE ",
    counts_against_goal!(),
    "), 0) AS spent_minor, \
     COALESCE(-SUM(s.minor_units) FILTER (WHERE NOT ",
    counts_against_goal!(),
    "), 0) + COALESCE(-SUM(s.minor_units - ",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE s.minor_units < 0 AND ",
    counts_against_goal!(),
    "), 0) AS left_out_minor, \
     COALESCE(SUM(",
    after_moved!("s.minor_units", both_counted_when_posted),
    ") FILTER (WHERE ",
    duplicate_lowering!(),
    "), 0) AS possible_duplicate_lowering_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id \
     JOIN transactions t ON t.id = s.transaction_id \
     WHERE s.goal_id IS NOT NULL AND c.kind = 'expense' AND t.pending = 0 \
     AND t.posted_on >= ?1 AND t.posted_on < ?2 \
     GROUP BY s.goal_id, month, t.currency ORDER BY s.goal_id, month, t.currency"
);

/// Uncategorized outflows by month, as the forecast's loose ends count them, on any
/// spendable account of the household's: a trade or a sweep elsewhere is never spending (R6),
/// and nor is what happens on money that isn't the household's (spec §8.11 B10).
const REPORT_UNCATEGORIZED: &str = concat!(
    "SELECT substr(t.posted_on, 1, 7) AS month, t.currency AS currency, COUNT(*) ",
    uncategorized!(both_counted_when_posted),
    " AS uncategorized_count, COALESCE(-SUM(",
    after_moved!("t.amount_minor", both_counted_when_posted),
    ") ",
    uncategorized!(both_counted_when_posted),
    ", 0) AS uncategorized_minor \
     FROM transactions t JOIN accounts a ON a.id = t.account_id \
     WHERE t.pending = 0 AND t.posted_on >= ?1 AND t.posted_on < ?2 AND ",
    the_households!(),
    " AND ",
    spendable!(),
    " GROUP BY month, t.currency HAVING uncategorized_count > 0 \
     ORDER BY month, t.currency"
);

fn month_actual_from_row(row: &SqliteRow) -> Result<MonthActual, StoreError> {
    Ok(MonthActual {
        month: parsed(row, "month")?,
        category: parsed(row, "category")?,
        kind: parsed(row, "kind")?,
        currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        net_minor: summed(row, "net_minor")?,
        left_out_minor: summed(row, "left_out_minor")?,
        possible_duplicate_minor: summed(row, "possible_duplicate_minor")?,
        possible_duplicate_lowering_minor: summed(row, "possible_duplicate_lowering_minor")?,
    })
}

fn goal_month_from_row(row: &SqliteRow) -> Result<(PlannedItemId, GoalMonth), StoreError> {
    Ok((
        parsed(row, "goal")?,
        GoalMonth {
            month: parsed(row, "month")?,
            currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
            spent_minor: summed(row, "spent_minor")?,
            left_out_minor: summed(row, "left_out_minor")?,
            possible_duplicate_lowering_minor: summed(row, "possible_duplicate_lowering_minor")?,
        },
    ))
}

fn month_uncategorized_from_row(row: &SqliteRow) -> Result<MonthUncategorized, StoreError> {
    Ok(MonthUncategorized {
        month: parsed(row, "month")?,
        currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        count: count(row, "uncategorized_count")?,
        total_minor: summed(row, "uncategorized_minor")?,
    })
}

fn month_not_household_from_row(row: &SqliteRow) -> Result<MonthNotHousehold, StoreError> {
    Ok(MonthNotHousehold {
        month: parsed(row, "month")?,
        currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        net_minor: summed(row, "net_minor")?,
    })
}

fn month_moved_from_row(row: &SqliteRow) -> Result<MonthMoved, StoreError> {
    Ok(MonthMoved {
        month: parsed(row, "month")?,
        currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        out_minor: summed(row, "out_minor")?,
        in_minor: summed(row, "in_minor")?,
    })
}

impl Store {
    /// Everything a plan versus actual report over `[from, to_exclusive)` reads, seen at
    /// one moment. [`PlanReportData::spent_transactions`] is read from the first to the last day
    /// of `payments`, which may be out of the window: its first payments may be for bills before
    /// it, and its last bills paid after it.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend
    /// failures, including a row that no longer parses.
    pub async fn plan_report_data(
        &self,
        from: Date,
        to_exclusive: Date,
        payments: (Date, Date),
    ) -> Result<PlanReportData, StoreError> {
        let (payments_from, payments_through) = payments;
        let payments_until = payments_through.tomorrow().unwrap_or(Date::MAX);
        let (from_date, to_date) = (from, to_exclusive);
        let (from, to_exclusive) = (from.to_string(), to_exclusive.to_string());
        // One read transaction: a sync committing midway can't split a report.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let month = CalendarMonth::of(from_date).map_err(StoreError::backend)?;
        let items = read_planned_items(&mut tx, true, month).await?;
        let settlements = settlements::all(&mut tx).await?;
        let actuals = sqlx::query(REPORT_ACTUALS)
            .bind(&from)
            .bind(&to_exclusive)
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(month_actual_from_row)
            .collect::<Result<_, _>>()?;
        let spent_transactions = sqlx::query(REPORT_SPENT_TRANSACTIONS)
            .bind(payments_from.to_string())
            .bind(payments_until.to_string())
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(spent_transaction_from_row)
            .collect::<Result<_, _>>()?;
        let earliest_transaction = earliest_transaction(&mut tx, &to_exclusive).await?;
        let goal_spent = sqlx::query(REPORT_GOAL_SPENT)
            .bind(&from)
            .bind(&to_exclusive)
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(goal_month_from_row)
            .collect::<Result<_, _>>()?;
        let uncategorized = sqlx::query(REPORT_UNCATEGORIZED)
            .bind(&from)
            .bind(&to_exclusive)
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(month_uncategorized_from_row)
            .collect::<Result<_, _>>()?;
        let not_household = sqlx::query(REPORT_NOT_HOUSEHOLD)
            .bind(&from)
            .bind(&to_exclusive)
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(month_not_household_from_row)
            .collect::<Result<_, _>>()?;
        let moved = sqlx::query(REPORT_MOVED)
            .bind(&from)
            .bind(&to_exclusive)
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(month_moved_from_row)
            .collect::<Result<_, _>>()?;
        let (cross_currency_links, rates) =
            transfer_rates::for_report(&mut tx, from_date, to_date).await?;
        let last_paid = CalendarMonth::of(payments_through).map_err(StoreError::backend)?;
        let covers = crate::covers::through(&mut tx, last_paid).await?;
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(PlanReportData {
            covers,
            items,
            settlements,
            actuals,
            spent_transactions,
            earliest_transaction,
            goal_spent,
            uncategorized,
            not_household,
            moved,
            cross_currency_links,
            rates,
        })
    }
}
