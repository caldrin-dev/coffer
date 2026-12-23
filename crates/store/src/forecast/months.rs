//! What a month's buckets read (money redesign §10): the forecast's data, and for the record of
//! closed months (spec §8.9 R9c) every transaction of the days it covers, all in one read
//! transaction. A closed month counts an account that was open when a transaction posted, as plan
//! versus actual does, so closing one later takes nothing out of a month that is over.

use super::{
    ForecastData, LooseEndsRow, SpentTransactionRow, loose_ends_from_row, read_forecast,
    spent_transaction_from_row,
};
use crate::spending_sql::{
    adds_to_category, left_out_of_category, splits_hold, uncategorized, without_splits,
};
use crate::transfer_links::{
    after_moved, both_counted_when_posted, counted_when_posted, link_amount, link_legs,
    link_stands, moved_minor,
};
use crate::{Store, StoreError};
use coffer_domain::forecast::bills_looked_at_from;
use jiff::civil::Date;
use sqlx::SqliteConnection;

/// Everything a month's buckets read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketsData {
    pub forecast: ForecastData,
    /// What today's forecast reads, where the record needs today's month and `forecast` is of
    /// another day.
    pub today: Option<ForecastData>,
    /// As [`ForecastData::spent_transactions`], over the days asked for, each as far as its
    /// account's latest balance by today shows it, on an account open when it posted. Empty when
    /// none was asked for.
    pub spent_transactions: Vec<SpentTransactionRow>,
}

/// What a month's buckets read besides the forecast of its day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthsToRead {
    /// The first and last day whose transactions are read.
    pub days: (Date, Date),
    /// Whether today's forecast is read too.
    pub with_today: bool,
}

/// What the closed months spent through the bound day `?3`, whatever the day `?1` its balances are
/// read at: one cut for every month, so that none counts what another leaves out.
const SPENT_IN_CLOSED_MONTHS: &str =
    spent_transactions!(both_counted_when_posted, " AND t.posted_on <= ?3");

/// What in a closed month could yet change a category's spending.
const CLOSED_LOOSE_ENDS: &str = loose_ends!(both_counted_when_posted, " AND t.posted_on <= ?3");

async fn spent_transactions(
    conn: &mut SqliteConnection,
    (from, through): (Date, Date),
    today: Date,
) -> Result<Vec<SpentTransactionRow>, StoreError> {
    sqlx::query(SPENT_IN_CLOSED_MONTHS)
        .bind(today.to_string())
        .bind(from.to_string())
        .bind(through.to_string())
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(spent_transaction_from_row)
        .collect()
}

/// [`CLOSED_LOOSE_ENDS`] from the day `from` through the day `through`, as the balances of `as_of`
/// show them.
async fn closed_loose_ends(
    conn: &mut SqliteConnection,
    as_of: Date,
    (from, through): (Date, Date),
) -> Result<Vec<LooseEndsRow>, StoreError> {
    sqlx::query(CLOSED_LOOSE_ENDS)
        .bind(as_of.to_string())
        .bind(from.to_string())
        .bind(through.to_string())
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(loose_ends_from_row)
        .collect()
}

impl Store {
    /// Everything the buckets of `as_of`'s month read, seen at one moment: what
    /// [`Store::forecast_data`] reads, then what `months` answers it needs of other months, which
    /// it works out from that. `None` reads no more.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend
    /// failures, including a row that no longer parses.
    pub async fn buckets_data(
        &self,
        as_of: Date,
        today: Date,
        months: impl FnOnce(&ForecastData) -> Option<MonthsToRead> + Send,
    ) -> Result<BucketsData, StoreError> {
        // One read transaction: a sync committing midway can't make the parts disagree.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let mut forecast = read_forecast(&mut tx, as_of).await?;
        if as_of != today {
            // A closed month counts what a later balance shows, so only the rest is missing.
            forecast.newer_spending = super::spending_not_shown(&mut tx, today, as_of).await?;
            let start = as_of.first_of_month();
            let month_before = (
                bills_looked_at_from(as_of),
                start.yesterday().unwrap_or(Date::MIN),
            );
            forecast.loose_ends = closed_loose_ends(&mut tx, as_of, (start, as_of)).await?;
            forecast.last_month_loose_ends =
                closed_loose_ends(&mut tx, as_of, month_before).await?;
        }
        let mut data = BucketsData {
            forecast,
            today: None,
            spent_transactions: Vec::new(),
        };
        if let Some(months) = months(&data.forecast) {
            data.spent_transactions = spent_transactions(&mut tx, months.days, today).await?;
            if months.with_today && as_of != today {
                data.today = Some(read_forecast(&mut tx, today).await?);
            }
        }
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}
