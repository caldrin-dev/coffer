//! What each currency's thresholds are set to (money redesign §4.6): at most one row per
//! currency, and none for one at its defaults.

use coffer_domain::money::Currency;
use coffer_domain::plan::{CurrencyThresholds, Thresholds, validate_threshold};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, SqliteExecutor};

use crate::convert::{corrupt, text};
use crate::{Store, StoreError, StoreTx};

fn thresholds_from_row(row: &SqliteRow) -> Result<(Currency, CurrencyThresholds), StoreError> {
    let currency = Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?;
    let auto_cover_minor: Option<i64> = row
        .try_get("auto_cover_minor")
        .map_err(StoreError::from_sqlx)?;
    if let Some(minor_units) = auto_cover_minor {
        validate_threshold(minor_units).map_err(|_| corrupt("stored threshold is invalid"))?;
    }
    Ok((currency, CurrencyThresholds { auto_cover_minor }))
}

pub(crate) async fn fetch_thresholds<'e>(
    executor: impl SqliteExecutor<'e>,
) -> Result<Thresholds, StoreError> {
    sqlx::query("SELECT currency, auto_cover_minor FROM currency_thresholds")
        .fetch_all(executor)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(thresholds_from_row)
        .collect()
}

impl Store {
    /// Every currency's thresholds as set; a currency missing is at its defaults.
    ///
    /// # Errors
    ///
    /// Backend failures, including a stored row that is not valid.
    pub async fn thresholds(&self) -> Result<Thresholds, StoreError> {
        fetch_thresholds(&self.pool).await
    }
}

impl StoreTx {
    /// The thresholds as seen by this transaction; see [`Store::thresholds`].
    ///
    /// # Errors
    ///
    /// Backend failures, including a stored row that is not valid.
    pub async fn thresholds(&mut self) -> Result<Thresholds, StoreError> {
        fetch_thresholds(&mut *self.tx).await
    }

    /// Set `currency`'s thresholds, replacing what it had; all at their defaults leaves no
    /// row. The caller validates them; the schema's CHECKs refuse what is out of range.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn put_thresholds(
        &mut self,
        currency: Currency,
        thresholds: &CurrencyThresholds,
    ) -> Result<(), StoreError> {
        let query = if *thresholds == CurrencyThresholds::default() {
            sqlx::query("DELETE FROM currency_thresholds WHERE currency = ?")
                .bind(currency.as_str())
        } else {
            sqlx::query(
                "INSERT INTO currency_thresholds (currency, auto_cover_minor) VALUES (?, ?) \
                 ON CONFLICT (currency) DO UPDATE SET \
                 auto_cover_minor = excluded.auto_cover_minor",
            )
            .bind(currency.as_str())
            .bind(thresholds.auto_cover_minor)
        };
        query
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
