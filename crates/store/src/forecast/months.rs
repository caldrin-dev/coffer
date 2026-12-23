//! What a month's buckets read (money redesign §10): the forecast's data, and for the record of
//! closed months (spec §8.9 R9c) every transaction of the days it covers, all in one read
//! transaction. A closed month counts an account that was open when a transaction posted, as plan
//! versus actual does, so closing one later takes nothing out of a month that is over.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    ForecastData, LooseEndsRow, NewerSpendingRow, SpentTransactionRow, loose_ends_from_row,
    newer_spending_from_row, read_forecast, spending_not_shown, spent_transaction_from_row,
};
use crate::convert::parsed;
use crate::spending_sql::{
    adds_to_category, left_out_of_category, splits_hold, uncategorized, without_splits,
};
use crate::transfer_links::{
    after_moved, both_counted_when_posted, counted_when_posted, link_amount, link_legs,
    link_stands, moved_minor, open_on,
};
use crate::{Store, StoreError, StoreTx};
use coffer_domain::forecast::bills_looked_at_from;
use coffer_domain::ids::AccountId;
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
    /// The accounts closed now that were open on the first day of a past month, by the rule that
    /// says which transactions `spent_transactions` holds. Empty for today's month.
    pub closed_since: BTreeSet<AccountId>,
}

/// What a month's buckets read besides the forecast of its day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthsToRead {
    /// The first and last day whose transactions are read.
    pub days: (Date, Date),
    /// The first day whose spending a bucket counts, later than the first of `days`, which only
    /// helps to match payments.
    pub counted_from: Date,
    /// Whether today's forecast is read too.
    pub with_today: bool,
}

/// What the closed months spent through the bound day `?3`, whatever the day `?1` its balances are
/// read at: one cut for every month, so that none counts what another leaves out.
const SPENT_IN_CLOSED_MONTHS: &str =
    spent_transactions!(both_counted_when_posted, " AND t.posted_on <= ?3");

/// What in a closed month could yet change a category's spending.
const CLOSED_LOOSE_ENDS: &str = loose_ends!(both_counted_when_posted, " AND t.posted_on <= ?3");

/// What cash accounts closed since spent, or have pending, from the bound day `?2` through `?3`
/// while they were open, that none of their balances by `?1` shows. The forecast leaves closed cash
/// out, since it isn't in the cash, but a closed month counts its spending. What only moved to
/// another counted account was never spending. From `?2` only: an account closed years ago would put
/// every later month in doubt.
const CLOSED_CASH_NOT_SHOWN: &str = concat!(
    "SELECT t.currency AS currency, COALESCE(-SUM(",
    after_moved!("t.amount_minor", both_counted_when_posted),
    ") FILTER (WHERE t.pending = 0), 0) AS total_minor, COALESCE(-SUM(",
    after_moved!("t.amount_minor", both_counted_when_posted),
    ") FILTER (WHERE t.pending = 1), 0) AS pending_minor \
     FROM transactions t JOIN accounts a ON a.id = t.account_id LEFT JOIN ",
    latest_balance!(),
    " WHERE t.amount_minor < 0 AND t.posted_on >= ?2 AND t.posted_on <= ?3 \
       AND NOT (t.pending = 1 AND t.flag_source_removed = 1) \
       AND (t.pending = 1 OR t.posted_on > COALESCE(b.on_date, '')) \
       AND a.closed_at IS NOT NULL AND a.liquidity = 'cash' AND ",
    counted_when_posted!("a", "t"),
    " GROUP BY t.currency ORDER BY t.currency"
);

/// The accounts closed now that were open on the bound day.
const CLOSED_SINCE: &str = concat!(
    "SELECT a.id AS id FROM accounts a WHERE a.closed_at IS NOT NULL AND ",
    open_on!("a", "?1"),
    " ORDER BY a.id"
);

/// What a closed month's spending through the day `through` misses, by currency: what the balances
/// by `today` don't show, of the accounts the forecast reads, and from the day `from` of those
/// closed since.
async fn closed_month_not_shown(
    conn: &mut SqliteConnection,
    today: Date,
    (from, through): (Date, Date),
) -> Result<Vec<NewerSpendingRow>, StoreError> {
    let mut rows = spending_not_shown(&mut *conn, today, through).await?;
    let closed = sqlx::query(CLOSED_CASH_NOT_SHOWN)
        .bind(today.to_string())
        .bind(from.to_string())
        .bind(through.to_string())
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?;
    for row in &closed {
        rows.push(newer_spending_from_row(row)?);
    }
    let mut by_currency = BTreeMap::new();
    for row in rows {
        let (total, pending) = by_currency.entry(row.currency).or_insert((0_i64, 0_i64));
        let sum = |one: i64, other: i64| one.checked_add(other).ok_or(StoreError::SumTooLarge);
        *total = sum(*total, row.total_minor)?;
        *pending = sum(*pending, row.pending_minor)?;
    }
    Ok(by_currency
        .into_iter()
        .map(
            |(currency, (total_minor, pending_minor))| NewerSpendingRow {
                currency,
                total_minor,
                pending_minor,
            },
        )
        .collect())
}

/// [`CLOSED_SINCE`] the day `day`.
async fn closed_since(
    conn: &mut SqliteConnection,
    day: Date,
) -> Result<BTreeSet<AccountId>, StoreError> {
    sqlx::query(CLOSED_SINCE)
        .bind(day.to_string())
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(|row| parsed(row, "id"))
        .collect()
}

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

/// [`CLOSED_LOOSE_ENDS`] from the day `from` through the day `through`, as the balances by `today`
/// show them, like the spending they could change.
async fn closed_loose_ends(
    conn: &mut SqliteConnection,
    today: Date,
    (from, through): (Date, Date),
) -> Result<Vec<LooseEndsRow>, StoreError> {
    sqlx::query(CLOSED_LOOSE_ENDS)
        .bind(today.to_string())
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
    /// Everything the buckets of `as_of`'s month read, seen at one moment: what a forecast from
    /// `as_of` reads, then what `months` answers it needs of other months, which it works out
    /// from that. `None` reads no more.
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
        let data = read_buckets(&mut tx, as_of, today, months).await?;
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}

impl StoreTx {
    /// [`Store::buckets_data`], as seen by this transaction.
    ///
    /// # Errors
    ///
    /// As [`Store::buckets_data`].
    pub async fn buckets_data(
        &mut self,
        as_of: Date,
        today: Date,
        months: impl FnOnce(&ForecastData) -> Option<MonthsToRead> + Send,
    ) -> Result<BucketsData, StoreError> {
        read_buckets(&mut self.tx, as_of, today, months).await
    }
}

/// [`Store::buckets_data`], as `conn` sees it.
pub(crate) async fn read_buckets(
    conn: &mut SqliteConnection,
    as_of: Date,
    today: Date,
    months: impl FnOnce(&ForecastData) -> Option<MonthsToRead> + Send,
) -> Result<BucketsData, StoreError> {
    let forecast = read_forecast(&mut *conn, as_of).await?;
    let months = months(&forecast);
    let mut data = BucketsData {
        forecast,
        today: None,
        spent_transactions: Vec::new(),
        closed_since: BTreeSet::new(),
    };
    if as_of != today {
        // A closed month counts what a later balance shows, so only the rest is missing, and
        // what a later balance shows can be in doubt.
        let start = as_of.first_of_month();
        let counted = (months.map_or(start, |months| months.counted_from), as_of);
        let month_before = (
            bills_looked_at_from(as_of),
            start.yesterday().unwrap_or(Date::MIN),
        );
        data.forecast.newer_spending = closed_month_not_shown(&mut *conn, today, counted).await?;
        data.forecast.loose_ends = closed_loose_ends(&mut *conn, today, (start, as_of)).await?;
        data.forecast.last_month_loose_ends =
            closed_loose_ends(&mut *conn, today, month_before).await?;
        data.closed_since = closed_since(&mut *conn, start).await?;
    }
    if let Some(months) = months {
        read_months(conn, as_of, today, months, &mut data).await?;
    }
    Ok(data)
}

/// Adds to `data`, of a forecast from `as_of`, what `months` asks for.
async fn read_months(
    conn: &mut SqliteConnection,
    as_of: Date,
    today: Date,
    months: MonthsToRead,
    data: &mut BucketsData,
) -> Result<(), StoreError> {
    data.spent_transactions = spent_transactions(&mut *conn, months.days, today).await?;
    if months.with_today && as_of != today {
        data.today = Some(read_forecast(conn, today).await?);
    }
    Ok(())
}

impl Store {
    /// Everything a forecast from `as_of` reads, then what `months` answers it needs of other
    /// months, seen at one moment. `None` reads no more. Unlike [`Store::buckets_data`], another
    /// day than today is read as a forecast from it, not as a closed month.
    ///
    /// # Errors
    ///
    /// As [`Store::buckets_data`].
    pub async fn forecast_data_with_months(
        &self,
        as_of: Date,
        today: Date,
        months: impl FnOnce(&ForecastData) -> Option<MonthsToRead> + Send,
    ) -> Result<BucketsData, StoreError> {
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let forecast = read_forecast(&mut tx, as_of).await?;
        let months = months(&forecast);
        let mut data = BucketsData {
            forecast,
            today: None,
            spent_transactions: Vec::new(),
            closed_since: BTreeSet::new(),
        };
        if let Some(months) = months {
            read_months(&mut tx, as_of, today, months, &mut data).await?;
        }
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}
