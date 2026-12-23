//! Future's settings, and what its projection reads of a year of transactions (money redesign
//! §4.7); [`crate::saving_ledger`] reads the transactions.

use coffer_domain::future::{FutureSettings, SavingLedger, history_start, saving_window};
use coffer_domain::fx::RateBook;
use coffer_domain::money::{Currency, Money};
use coffer_domain::net_worth::NetWorthInterval;
use coffer_domain::policy::AccountScope;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, SqliteExecutor};

use crate::convert::{corrupt, int, text_opt};
use crate::fx::load_rate_book;
use crate::net_worth::fetch_net_worth;
use crate::saving_ledger::saving_ledger;
use crate::{NetWorthData, Store, StoreError, StoreTx};

/// Everything the projection reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FutureData {
    pub settings: FutureSettings,
    /// What a report of every account reads, month by month from [`history_start`] to today.
    pub net_worth: NetWorthData,
    /// What moved in the 12 complete months before today's.
    pub saving: SavingLedger,
    /// The rates today of the currencies of `saving`'s lines, and of the display currency.
    pub rates: RateBook,
}

/// The amount in the columns `minor` and `currency`, which the schema holds together.
fn money_opt(row: &SqliteRow, minor: &str, currency: &str) -> Result<Option<Money>, StoreError> {
    let minor: Option<i64> = row.try_get(minor).map_err(StoreError::from_sqlx)?;
    match (minor, text_opt(row, currency)?) {
        (None, None) => Ok(None),
        (Some(minor_units), Some(code)) => Ok(Some(Money {
            minor_units,
            currency: Currency::parse(&code).map_err(StoreError::backend)?,
        })),
        _ => Err(corrupt("a future amount without its currency")),
    }
}

async fn fetch_future_settings<'e>(
    executor: impl SqliteExecutor<'e>,
) -> Result<FutureSettings, StoreError> {
    let row = sqlx::query(
        "SELECT target_minor, target_currency, growth_bp, saving_minor, saving_currency, \
         include_house FROM future_settings WHERE id = 1",
    )
    .fetch_one(executor)
    .await
    .map_err(StoreError::from_sqlx)?;
    let settings = FutureSettings {
        target: money_opt(&row, "target_minor", "target_currency")?,
        growth_bp: row.try_get("growth_bp").map_err(StoreError::from_sqlx)?,
        monthly_saving: money_opt(&row, "saving_minor", "saving_currency")?,
        include_house: int(&row, "include_house")? != 0,
    };
    settings
        .validate()
        .map_err(|_| corrupt("stored future settings are invalid"))?;
    Ok(settings)
}

impl Store {
    /// What the household chose for its projection; the defaults until it chose.
    ///
    /// # Errors
    ///
    /// Backend failures, including a stored row that is not valid settings.
    pub async fn future_settings(&self) -> Result<FutureSettings, StoreError> {
        fetch_future_settings(&self.pool).await
    }

    /// Everything the projection reads, seen at one moment. `today` is the household's day.
    ///
    /// It sums every one of the household's accounts: a caller must not answer it to anyone
    /// who can't read them all.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend failures,
    /// including a row that no longer parses.
    pub async fn future_data(&self, today: Date) -> Result<FutureData, StoreError> {
        let window = saving_window(today).map_err(StoreError::backend)?;
        // One read transaction: a sync, a rate or a setting committing midway can't split a
        // projection.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let settings = fetch_future_settings(&mut *tx).await?;
        let net_worth = fetch_net_worth(
            &mut tx,
            &AccountScope::All,
            history_start(today),
            today,
            NetWorthInterval::Month,
        )
        .await?;
        let saving = saving_ledger(&mut tx, window, today).await?;
        let mut currencies: Vec<Currency> = saving.lines.iter().map(|line| line.currency).collect();
        currencies.extend(net_worth.display);
        currencies.sort_unstable();
        currencies.dedup();
        let rates = load_rate_book(&mut tx, &currencies, today, today).await?;
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(FutureData {
            settings,
            net_worth,
            saving,
            rates,
        })
    }
}

impl StoreTx {
    /// The projection's settings as seen by this transaction; see
    /// [`Store::future_settings`].
    ///
    /// # Errors
    ///
    /// Backend failures, including a stored row that is not valid settings.
    pub async fn future_settings(&mut self) -> Result<FutureSettings, StoreError> {
        fetch_future_settings(&mut *self.tx).await
    }

    /// Replace the projection's settings, all of them. The caller validates them; the
    /// schema's CHECKs refuse what is out of range.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn set_future_settings(
        &mut self,
        settings: &FutureSettings,
    ) -> Result<(), StoreError> {
        let minor = |amount: Option<Money>| amount.map(|amount| amount.minor_units);
        let code = |amount: Option<Money>| amount.map(|amount| amount.currency.to_string());
        sqlx::query(
            "UPDATE future_settings SET target_minor = ?, target_currency = ?, growth_bp = ?, \
             saving_minor = ?, saving_currency = ?, include_house = ? WHERE id = 1",
        )
        .bind(minor(settings.target))
        .bind(code(settings.target))
        .bind(settings.growth_bp)
        .bind(minor(settings.monthly_saving))
        .bind(code(settings.monthly_saving))
        .bind(i64::from(settings.include_house))
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
