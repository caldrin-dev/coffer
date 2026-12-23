//! What a month's buckets read (money redesign §10): the forecast's data, and for a budget that
//! repeats less often than monthly, what was spent in each month since its period began, all in one
//! read transaction.

use super::{
    CategorySpentRow, ForecastData, SpentTransactionRow, category_spent_from_row, read_forecast,
    transaction_spending,
};
use crate::convert::parsed;
use crate::spending_sql::{adds_to_category, left_out_of_category, splits_hold};
use crate::transfer_links::{
    after_moved, both_counted, counted_cash, link_amount, link_legs, link_stands, moved_minor,
};
use crate::{Store, StoreError};
use coffer_domain::forecast::payments_read_from;
use coffer_domain::plan::CalendarMonth;
use jiff::civil::Date;
use sqlx::SqliteConnection;

/// Everything a month's buckets read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketsData {
    pub forecast: ForecastData,
    /// `None` when no earlier month was asked for.
    pub since: Option<MonthsSpending>,
}

/// What was spent from the first month asked for on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthsSpending {
    /// Each category's spending in each month through `as_of`, ordered by month, by the rules of
    /// [`ForecastData::category_spent`] but negative when refunds exceed what was spent. All of it
    /// is as far as `as_of`'s balances show it, whatever balance each month had.
    pub category_spent: Vec<(CalendarMonth, CategorySpentRow)>,
    /// As [`ForecastData::spent_transactions`], from what can have paid the first month's bills.
    pub spent_transactions: Vec<SpentTransactionRow>,
}

/// [`CATEGORY_SPENT`](super::CATEGORY_SPENT) by month, and not floored: a refund lowers what the
/// months before it spent.
const CATEGORY_SPENT_BY_MONTH: &str = concat!(
    "SELECT substr(t.posted_on, 1, 7) AS month, s.category_id AS category, \
     t.currency AS currency, -SUM(",
    after_moved!("s.minor_units", both_counted),
    ") AS spent_minor \
     FROM transaction_splits s JOIN categories c ON c.id = s.category_id, ",
    shown_this_month!(),
    " AND s.transaction_id = t.id AND s.goal_id IS NULL AND c.kind = 'expense' \
     AND NOT ",
    left_out_of_category!(),
    " GROUP BY month, s.category_id, t.currency ORDER BY month, s.category_id, t.currency"
);

/// The spending of each month from `first` through the day `as_of`.
async fn months_spending(
    conn: &mut SqliteConnection,
    first: CalendarMonth,
    as_of: Date,
    payments_through: Date,
) -> Result<MonthsSpending, StoreError> {
    let category_spent = sqlx::query(CATEGORY_SPENT_BY_MONTH)
        .bind(as_of.to_string())
        .bind(first.first_day().to_string())
        .fetch_all(&mut *conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(|row| Ok((parsed(row, "month")?, category_spent_from_row(row)?)))
        .collect::<Result<_, StoreError>>()?;
    let read_from = payments_read_from(first.first_day()).to_string();
    let spent_transactions =
        transaction_spending(conn, &read_from, &payments_through.to_string()).await?;
    Ok(MonthsSpending {
        category_spent,
        spent_transactions,
    })
}

impl Store {
    /// Everything the buckets of `as_of`'s month read, seen at one moment: what
    /// [`Store::forecast_data`] reads, then the spending of every month from the one `first_month`
    /// answers, which it works out from that. `None` reads no more.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend
    /// failures, including a row that no longer parses.
    pub async fn buckets_data(
        &self,
        as_of: Date,
        payments_through: Date,
        first_month: impl FnOnce(&ForecastData) -> Option<CalendarMonth> + Send,
    ) -> Result<BucketsData, StoreError> {
        // One read transaction: a sync committing midway can't make the parts disagree.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let forecast = read_forecast(&mut tx, as_of, payments_through).await?;
        let since = match first_month(&forecast) {
            Some(first) => Some(months_spending(&mut tx, first, as_of, payments_through).await?),
            None => None,
        };
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(BucketsData { forecast, since })
    }
}
