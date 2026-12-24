//! Daily balance snapshots: one per account per day. A write replaces the day's.

use coffer_domain::accounts::BalanceSource;
use coffer_domain::ids::{AccountId, ProviderAccountId};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite, SqliteExecutor};

use crate::convert::{parsed, parsed_opt, time, time_opt};
use crate::{Page, PageRequest, Store, StoreError, StoreTx};

/// An account's balance at the end of one calendar day, in the account's
/// currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceSnapshot {
    pub account: AccountId,
    pub on: Date,
    pub balance_minor: i64,
    pub source: BalanceSource,
    /// When this value was written.
    pub recorded_at: Timestamp,
}

macro_rules! columns {
    () => {
        "account_id, on_date, balance_minor, source, recorded_at"
    };
}

pub(crate) fn snapshot_from_row(row: &SqliteRow) -> Result<BalanceSnapshot, StoreError> {
    Ok(BalanceSnapshot {
        account: parsed(row, "account_id")?,
        on: parsed(row, "on_date")?,
        balance_minor: row
            .try_get("balance_minor")
            .map_err(StoreError::from_sqlx)?,
        source: parsed(row, "source")?,
        recorded_at: time(row, "recorded_at")?,
    })
}

async fn fetch_latest<'e>(
    executor: impl SqliteExecutor<'e>,
    account: AccountId,
) -> Result<Option<BalanceSnapshot>, StoreError> {
    sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM balance_snapshots WHERE account_id = ? ORDER BY on_date DESC LIMIT 1"
    ))
    .bind(account.to_string())
    .fetch_optional(executor)
    .await
    .map_err(StoreError::from_sqlx)?
    .as_ref()
    .map(snapshot_from_row)
    .transpose()
}

impl StoreTx {
    /// The account's snapshot of the day `on`, if any.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn balance_on(
        &mut self,
        account: AccountId,
        on: Date,
    ) -> Result<Option<BalanceSnapshot>, StoreError> {
        sqlx::query(concat!(
            "SELECT ",
            columns!(),
            " FROM balance_snapshots WHERE account_id = ? AND on_date = ?"
        ))
        .bind(account.to_string())
        .bind(on.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?
        .as_ref()
        .map(snapshot_from_row)
        .transpose()
    }

    /// An account's most recent snapshot, if any, inside the transaction.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn latest_balance(
        &mut self,
        account: AccountId,
    ) -> Result<Option<BalanceSnapshot>, StoreError> {
        fetch_latest(&mut *self.tx, account).await
    }

    /// Record `snapshot`, replacing any snapshot of the same account and day,
    /// and return the one it replaced. If its value or source changed, the daily
    /// rows it moves are rewritten in this transaction.
    ///
    /// # Errors
    ///
    /// Backend failures, including an account that does not exist.
    pub async fn upsert_balance(
        &mut self,
        snapshot: BalanceSnapshot,
    ) -> Result<Option<BalanceSnapshot>, StoreError> {
        self.write_snapshot(snapshot, None, None).await
    }

    /// Which provider account's balance the day `on` of `account` holds, if one's, and the
    /// instant the last one reported there was given for. `None` for a day with no balance.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn balance_reported_by(
        &mut self,
        account: AccountId,
        on: Date,
    ) -> Result<Option<(Option<ProviderAccountId>, Option<Timestamp>)>, StoreError> {
        sqlx::query(
            "SELECT provider_account_id, reported_at FROM balance_snapshots \
             WHERE account_id = ? AND on_date = ?",
        )
        .bind(account.to_string())
        .bind(on.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?
        .map(|row| {
            Ok((
                parsed_opt(&row, "provider_account_id")?,
                time_opt(&row, "reported_at")?,
            ))
        })
        .transpose()
    }

    /// [`StoreTx::upsert_balance`] for a `sync` snapshot, remembering that
    /// `provider_account` reported it, so that unbinding takes back its own only, and the
    /// instant it gave, if any.
    ///
    /// # Errors
    ///
    /// Backend failures, including an account or provider account that does not exist, or a
    /// snapshot of another source.
    pub async fn upsert_reported_balance(
        &mut self,
        snapshot: BalanceSnapshot,
        provider_account: ProviderAccountId,
        reported_at: Option<Timestamp>,
    ) -> Result<Option<BalanceSnapshot>, StoreError> {
        self.write_snapshot(snapshot, Some(provider_account), reported_at)
            .await
    }

    async fn write_snapshot(
        &mut self,
        snapshot: BalanceSnapshot,
        provider_account: Option<ProviderAccountId>,
        reported_at: Option<Timestamp>,
    ) -> Result<Option<BalanceSnapshot>, StoreError> {
        let previous = self.balance_on(snapshot.account, snapshot.on).await?;
        let account = snapshot.account.to_string();
        let on = snapshot.on.to_string();
        sqlx::query(
            "INSERT INTO balance_snapshots \
             (account_id, on_date, balance_minor, source, recorded_at, provider_account_id, \
              reported_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (account_id, on_date) DO UPDATE SET \
             balance_minor = excluded.balance_minor, source = excluded.source, \
             recorded_at = excluded.recorded_at, \
             provider_account_id = excluded.provider_account_id, \
             reported_at = CASE WHEN excluded.source = 'manual' THEN reported_at \
                 ELSE excluded.reported_at END",
        )
        .bind(&account)
        .bind(&on)
        .bind(snapshot.balance_minor)
        .bind(snapshot.source.as_str())
        .bind(snapshot.recorded_at.as_millisecond())
        .bind(provider_account.map(|id| id.to_string()))
        .bind(reported_at.map(Timestamp::as_millisecond))
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let unchanged = previous.as_ref().is_some_and(|known| {
            known.balance_minor == snapshot.balance_minor && known.source == snapshot.source
        });
        if !unchanged {
            self.refresh_after_snapshot(snapshot.account, snapshot.on)
                .await?;
        }
        Ok(previous)
    }

    /// Remove `account`'s snapshot of the day `on`, whatever its source, and rewrite the
    /// daily rows that carried it in this transaction. A day with none changes nothing.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn remove_balance(&mut self, account: AccountId, on: Date) -> Result<(), StoreError> {
        let removed =
            sqlx::query("DELETE FROM balance_snapshots WHERE account_id = ? AND on_date = ?")
                .bind(account.to_string())
                .bind(on.to_string())
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?
                .rows_affected();
        if removed > 0 {
            self.refresh_after_snapshot(account, on).await?;
        }
        Ok(())
    }
}

impl Store {
    /// An account's snapshots, newest day first. `from` is inclusive and
    /// `to` exclusive. The returned cursor continues after the last item of
    /// the page.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidCursor`] if `page.after` is not a cursor issued by
    /// this method; otherwise a backend error.
    pub async fn list_balances(
        &self,
        account: AccountId,
        from: Option<Date>,
        to: Option<Date>,
        page: &PageRequest,
    ) -> Result<Page<BalanceSnapshot>, StoreError> {
        let limit = page.effective_limit();
        let after = page
            .after
            .as_deref()
            .map(|cursor| {
                cursor
                    .parse::<Date>()
                    .map_err(|_| StoreError::InvalidCursor)
            })
            .transpose()?;
        let mut query = QueryBuilder::<Sqlite>::new(concat!(
            "SELECT ",
            columns!(),
            " FROM balance_snapshots WHERE account_id = "
        ));
        query.push_bind(account.to_string());
        if let Some(from) = from {
            query.push(" AND on_date >= ").push_bind(from.to_string());
        }
        if let Some(to) = to {
            query.push(" AND on_date < ").push_bind(to.to_string());
        }
        if let Some(after) = after {
            query.push(" AND on_date < ").push_bind(after.to_string());
        }
        // One extra row tells whether another page exists.
        query
            .push(" ORDER BY on_date DESC LIMIT ")
            .push_bind(i64::from(limit) + 1);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?;
        let mut items = rows
            .iter()
            .map(snapshot_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        let next = if items.len() > limit as usize {
            items.truncate(limit as usize);
            items.last().map(|snapshot| snapshot.on.to_string())
        } else {
            None
        };
        Ok(Page { items, next })
    }

    /// An account's most recent snapshot, if any.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn latest_balance(
        &self,
        account: AccountId,
    ) -> Result<Option<BalanceSnapshot>, StoreError> {
        fetch_latest(&self.pool, account).await
    }
}
