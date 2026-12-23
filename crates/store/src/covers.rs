//! Covers (money redesign §4.6): a bucket's overspend of one month taken from another bucket, a goal
//! or the emergency fund. A row is never changed, only added or deleted.

use coffer_domain::ids::{AgentTokenId, CoverId, MemberId, PlannedItemId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{CalendarMonth, CoverSource};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{SqliteConnection, SqliteExecutor};

use crate::convert::{corrupt, int, parsed, parsed_opt, text, time};
use crate::members::expect_one;
use crate::{Store, StoreError, StoreTx};

const BUCKET: &str = "bucket";
const EMERGENCY_FUND: &str = "emergency_fund";

/// A stored cover: what it takes from where, and who made it when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverRecord {
    pub id: CoverId,
    /// The month whose overspend it covers.
    pub month: CalendarMonth,
    /// The household's day it was made, in `month`.
    pub on: Date,
    pub from: CoverSource,
    pub to: PlannedItemId,
    pub amount: Money,
    pub member: MemberId,
    /// The agent token the member acted through; `None` when signed in.
    pub agent: Option<AgentTokenId>,
    pub created_at: Timestamp,
}

fn from_row(row: &SqliteRow) -> Result<CoverRecord, StoreError> {
    let from = match (text(row, "source")?.as_str(), parsed_opt(row, "from_item")?) {
        (BUCKET, Some(item)) => CoverSource::Bucket(item),
        (EMERGENCY_FUND, None) => CoverSource::EmergencyFund,
        _ => return Err(corrupt("a cover's source doesn't fit its item")),
    };
    Ok(CoverRecord {
        id: parsed(row, "id")?,
        month: parsed(row, "month")?,
        on: parsed(row, "on_date")?,
        from,
        to: parsed(row, "to_item")?,
        amount: Money {
            minor_units: int(row, "amount_minor")?,
            currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
        },
        member: parsed(row, "made_by_member")?,
        agent: parsed_opt(row, "made_by_agent")?,
        created_at: time(row, "created_at")?,
    })
}

/// Every cover made for `month` or an earlier one, ordered by month and id. The ledger limits how
/// many a month holds.
pub(crate) async fn through(
    conn: &mut SqliteConnection,
    month: CalendarMonth,
) -> Result<Vec<CoverRecord>, StoreError> {
    sqlx::query("SELECT * FROM covers WHERE month <= ? ORDER BY month, id")
        .bind(month.to_string())
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(from_row)
        .collect()
}

async fn in_month<'e>(
    executor: impl SqliteExecutor<'e>,
    month: CalendarMonth,
) -> Result<Vec<CoverRecord>, StoreError> {
    sqlx::query("SELECT * FROM covers WHERE month = ? ORDER BY id")
        .bind(month.to_string())
        .fetch_all(executor)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(from_row)
        .collect()
}

impl StoreTx {
    /// The covers made for `month`, in the order they were made, as seen by this transaction.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn covers_in(
        &mut self,
        month: CalendarMonth,
    ) -> Result<Vec<CoverRecord>, StoreError> {
        in_month(&mut *self.tx, month).await
    }

    /// The covers with `item` on either side, ordered by month and id.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn covers_of_item(
        &mut self,
        item: PlannedItemId,
    ) -> Result<Vec<CoverRecord>, StoreError> {
        sqlx::query("SELECT * FROM covers WHERE from_item = ?1 OR to_item = ?1 ORDER BY month, id")
            .bind(item.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(from_row)
            .collect()
    }

    /// One cover.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown one; backend failures, or a row that no longer parses.
    pub async fn get_cover(&mut self, id: CoverId) -> Result<CoverRecord, StoreError> {
        let row = sqlx::query("SELECT * FROM covers WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .ok_or(StoreError::NotFound)?;
        from_row(&row)
    }

    /// Stores a cover.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist and a day outside the month.
    pub async fn insert_cover(&mut self, record: &CoverRecord) -> Result<(), StoreError> {
        let (source, from_item) = match record.from {
            CoverSource::Bucket(item) => (BUCKET, Some(item.to_string())),
            CoverSource::EmergencyFund => (EMERGENCY_FUND, None),
        };
        sqlx::query(
            "INSERT INTO covers (id, month, on_date, source, from_item, to_item, amount_minor, \
             currency, made_by_member, made_by_agent, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(record.id.to_string())
        .bind(record.month.to_string())
        .bind(record.on.to_string())
        .bind(source)
        .bind(from_item)
        .bind(record.to.to_string())
        .bind(record.amount.minor_units)
        .bind(record.amount.currency.as_str())
        .bind(record.member.to_string())
        .bind(record.agent.map(|agent| agent.to_string()))
        .bind(record.created_at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Deletes a cover.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown one.
    pub async fn delete_cover(&mut self, id: CoverId) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM covers WHERE id = ?")
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }
}

impl Store {
    /// The covers made for `month`, in the order they were made.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn covers_in(&self, month: CalendarMonth) -> Result<Vec<CoverRecord>, StoreError> {
        in_month(&self.pool, month).await
    }
}
