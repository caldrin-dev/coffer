//! Future's settings, and what its projection reads of a year of transactions (money redesign
//! §4.7). What came in and what was spent are plan versus actual's own queries, with two
//! differences: money spent on a goal is spending, as in the spending report, since it left net
//! worth, and what came from another of the household's own accounts is neither income nor a
//! refund. [`crate::saving_flows`] says where the transfers went.

use std::collections::BTreeMap;

use coffer_domain::future::{FutureSettings, SavingFlows, SavingMonth, saving_window};
use coffer_domain::fx::RateBook;
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::CalendarMonth;
use coffer_domain::transactions::CategoryKind;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, SqliteConnection, SqliteExecutor};

use crate::convert::{corrupt, int, parsed_opt, text_opt};
use crate::fx::load_rate_book;
use crate::household::fetch_display_currency;
use crate::plan_report::{ActualsFor, month_actuals, month_uncategorized};
use crate::saving_flows::saving_flows;
use crate::spending_sql::the_households;
use crate::{Store, StoreError, StoreTx};

/// What the projection reads besides net worth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FutureData {
    pub settings: FutureSettings,
    /// What came in and was spent in the 12 complete months before today's, ordered by month
    /// and currency. A month and currency with neither has no row.
    pub saving_months: Vec<SavingMonth>,
    /// Where the transfers of the same months went.
    pub flows: SavingFlows,
    /// The day of the first posted transaction on the household's accounts, whenever it was.
    pub first_transaction: Option<Date>,
    /// The rates today of the currencies of `saving_months` and `flows`, and of the display
    /// currency.
    pub rates: RateBook,
}

const FIRST_TRANSACTION: &str = concat!(
    "SELECT MIN(t.posted_on) AS first_on \
     FROM transactions t JOIN accounts a ON a.id = t.account_id \
     WHERE t.pending = 0 AND ",
    the_households!()
);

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

/// What came in and was spent in `[from, to_exclusive)`, by month and currency.
async fn saving_months(
    conn: &mut SqliteConnection,
    from: Date,
    to_exclusive: Date,
) -> Result<Vec<SavingMonth>, StoreError> {
    // Income, spending, positive for money out, the spending left out and the income that may
    // be there twice.
    let mut months: BTreeMap<(CalendarMonth, Currency), [i128; 4]> = BTreeMap::new();
    for actual in month_actuals(&mut *conn, from, to_exclusive, ActualsFor::Saving).await? {
        let [income, spending, left_out, twice] =
            months.entry((actual.month, actual.currency)).or_default();
        match actual.kind {
            CategoryKind::Income => {
                *income += i128::from(actual.net_minor);
                *twice += i128::from(actual.possible_duplicate_minor);
            }
            CategoryKind::Expense => {
                *spending -= i128::from(actual.net_minor);
                *left_out += i128::from(actual.left_out_minor);
            }
            CategoryKind::Transfer => {}
        }
    }
    for uncategorized in month_uncategorized(conn, from, to_exclusive).await? {
        let [_, spending, ..] = months
            .entry((uncategorized.month, uncategorized.currency))
            .or_default();
        *spending += i128::from(uncategorized.total_minor);
    }
    let minor = |sum: i128| i64::try_from(sum).map_err(|_| StoreError::SumTooLarge);
    months
        .into_iter()
        .filter(|&(_, sums)| sums != [0; 4])
        .map(|((month, currency), [income, spending, left_out, twice])| {
            Ok(SavingMonth {
                month,
                currency,
                income_minor: minor(income)?,
                spending_minor: minor(spending)?,
                spending_left_out_minor: minor(left_out)?,
                duplicate_income_minor: minor(twice)?,
            })
        })
        .collect()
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

    /// Everything the projection reads besides net worth, seen at one moment. `today` is the
    /// household's day.
    ///
    /// It sums every one of the household's accounts: a caller must not answer it to anyone
    /// who can't read them all.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend failures,
    /// including a row that no longer parses.
    pub async fn future_data(&self, today: Date) -> Result<FutureData, StoreError> {
        let (from, to_exclusive) = saving_window(today).map_err(StoreError::backend)?;
        // One read transaction: a sync committing midway can't split a projection.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let settings = fetch_future_settings(&mut *tx).await?;
        let saving_months = saving_months(&mut tx, from, to_exclusive).await?;
        let flows = saving_flows(&mut tx, from, to_exclusive).await?;
        let first = sqlx::query(FIRST_TRANSACTION)
            .fetch_one(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let first_transaction = parsed_opt(&first, "first_on")?;
        let mut currencies: Vec<Currency> = saving_months.iter().map(|row| row.currency).collect();
        currencies.extend(flows.out.iter().map(|row| row.currency));
        currencies.extend(flows.accounts.iter().map(|row| row.currency));
        currencies.extend(fetch_display_currency(&mut *tx).await?);
        currencies.sort_unstable();
        currencies.dedup();
        let rates = load_rate_book(&mut tx, &currencies, today, today).await?;
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(FutureData {
            settings,
            saving_months,
            flows,
            first_transaction,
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
