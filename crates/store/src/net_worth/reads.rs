//! What one net worth report reads (spec §8.10), gathered in one read transaction
//! so that a fill or a rebuild can't split it. Everything but the state and the
//! household's settings is filtered in the query by the accounts in scope (N2).

use std::collections::BTreeSet;

use coffer_domain::accounts::BelongsTo;
use coffer_domain::fx::FxCoverage;
use coffer_domain::ids::AccountId;
use coffer_domain::money::Currency;
use coffer_domain::net_worth::{DailyValue, MIN_VALUE_DATE, NetWorthInterval, period_ends};
use coffer_domain::policy::AccountScope;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row as _, Sqlite, SqliteConnection};

use super::{NetWorthState, fetch_state};
use crate::accounts::accounts_in_scope;
use crate::convert::{corrupt, int, parsed, parsed_opt, text_opt};
use crate::fx::{coverage_from_row, currencies_with_manual_rates};
use crate::household::{fetch_display_currency, fetch_forecast_settings};
use crate::{AccountRecord, Store, StoreError};

/// Everything a report for one scope reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetWorthData {
    pub state: NetWorthState,
    pub display: Option<Currency>,
    pub stale_after_days: u16,
    /// The accounts in scope, closed ones too, oldest first.
    pub accounts: Vec<AccountRecord>,
    /// The rows on each period's last day, by account and day, up to the last day filled,
    /// of the accounts a report sums: those included, and every one in a bucket.
    pub rows: Vec<DailyValue>,
    /// The first day each account in scope has a value, of those that have one by
    /// the last day filled. It comes from the snapshots, the source of truth, so
    /// a row missing from the table shows as a hole even on that first day.
    pub first_on: Vec<(AccountId, Date)>,
    /// The accounts in scope that have any balance at all, whatever its day: `first_on` leaves
    /// out one whose first is past the last day filled, which is not one that never had one.
    pub with_balance: Vec<AccountId>,
    /// What is known of fetching the rates of the accounts' currencies and the
    /// display currency, by currency. It names no other currency, but what it says
    /// of these can depend on an account outside the scope: see
    /// [`Store::net_worth_data`].
    pub coverage: Vec<FxCoverage>,
    /// Those of the same currencies holding a rate an admin entered, whatever the fetches
    /// say of them. Exposed only as `coverage` is.
    pub manual_rates_held: Vec<Currency>,
}

fn daily_value_from_row(row: &SqliteRow) -> Result<DailyValue, StoreError> {
    Ok(DailyValue {
        account: parsed(row, "account_id")?,
        on: parsed(row, "on_date")?,
        balance_minor: int(row, "balance_minor")?,
        balance_on: parsed(row, "balance_on")?,
        balance_source: parsed(row, "balance_source")?,
        display: text_opt(row, "display_currency")?
            .map(|code| Currency::parse(&code).map_err(StoreError::backend))
            .transpose()?,
        display_minor: row
            .try_get("display_minor")
            .map_err(StoreError::from_sqlx)?,
        rate_on: parsed_opt(row, "rate_on")?,
        rate_leg: parsed_opt(row, "rate_leg")?,
        manual_rate_leg: parsed_opt(row, "manual_rate_leg")?,
        conversion: parsed(row, "conversion")?,
    })
}

/// Pushes `(?, ?, …)` for `values`, which must not be empty.
pub(super) fn push_list<T: ToString>(query: &mut QueryBuilder<Sqlite>, values: &[T]) {
    query.push(" (");
    let mut separated = query.separated(", ");
    for value in values {
        separated.push_bind(value.to_string());
    }
    separated.push_unseparated(")");
}

/// `head` over the rows of `accounts` on `dates`, each named, never a scan.
fn rows_query(head: &'static str, accounts: &[AccountId], dates: &[Date]) -> QueryBuilder<Sqlite> {
    let mut query = QueryBuilder::new(head);
    query.push(" FROM account_daily_values WHERE account_id IN");
    push_list(&mut query, accounts);
    query.push(" AND on_date IN");
    push_list(&mut query, dates);
    query.push(" ORDER BY account_id, on_date");
    query
}

async fn fetch_rows(
    conn: &mut SqliteConnection,
    accounts: &[AccountId],
    dates: &[Date],
    display: Option<Currency>,
) -> Result<Vec<DailyValue>, StoreError> {
    if accounts.is_empty() || dates.is_empty() {
        return Ok(Vec::new());
    }
    let rows = rows_query("SELECT *", accounts, dates)
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(daily_value_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    if rows.iter().any(|row| row.display != display) {
        return Err(corrupt("a daily value is not in the display currency"));
    }
    Ok(rows)
}

/// Of the accounts asked about, when each first has a value and which have a balance at all.
#[derive(Default)]
struct Firsts {
    first_on: Vec<(AccountId, Date)>,
    with_balance: Vec<AccountId>,
}

async fn fetch_firsts(
    conn: &mut SqliteConnection,
    accounts: &[AccountId],
    through: Date,
) -> Result<Firsts, StoreError> {
    let mut firsts = Firsts::default();
    if accounts.is_empty() {
        return Ok(firsts);
    }
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT account_id, MIN(on_date) AS first_on FROM balance_snapshots WHERE account_id IN",
    );
    push_list(&mut query, accounts);
    query.push(" GROUP BY account_id ORDER BY account_id");
    let rows = query
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?;
    for row in &rows {
        let account = parsed(row, "account_id")?;
        firsts.with_balance.push(account);
        let first = parsed::<Date>(row, "first_on")?.max(MIN_VALUE_DATE);
        if first <= through {
            firsts.first_on.push((account, first));
        }
    }
    Ok(firsts)
}

/// The currencies of `accounts` and the display currency, in code order.
fn codes_of(accounts: &[AccountRecord], display: Option<Currency>) -> Vec<Currency> {
    let codes: BTreeSet<Currency> = accounts
        .iter()
        .map(|one| one.currency)
        .chain(display)
        .collect();
    codes.into_iter().collect()
}

async fn fetch_coverage(
    conn: &mut SqliteConnection,
    codes: &[Currency],
) -> Result<Vec<FxCoverage>, StoreError> {
    if codes.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = QueryBuilder::<Sqlite>::new("SELECT * FROM fx_coverage WHERE currency IN");
    push_list(&mut query, codes);
    query.push(" ORDER BY currency");
    query
        .build()
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?
        .iter()
        .map(coverage_from_row)
        .collect()
}

/// What [`Store::net_worth_data`] answers, read on `conn`, which must be in a transaction for
/// it to be of one moment.
pub(crate) async fn fetch_net_worth(
    conn: &mut SqliteConnection,
    scope: &AccountScope,
    from: Date,
    to: Date,
    interval: NetWorthInterval,
) -> Result<NetWorthData, StoreError> {
    let days_by = |through: Date, _: &[AccountRecord]| {
        let end = to.min(through);
        if from > end {
            return Ok(Vec::new());
        }
        let periods = period_ends(from, end, interval)
            .map_err(|_| StoreError::Invalid("a range a report refuses"))?;
        Ok(periods.iter().map(|period| period.on).collect())
    };
    fetch_on_days(conn, scope, days_by).await
}

/// As [`fetch_net_worth`], with the rows of the days that `days_by` names once it is told the
/// last day filled and the accounts.
pub(super) async fn fetch_on_days(
    conn: &mut SqliteConnection,
    scope: &AccountScope,
    days_by: impl FnOnce(Date, &[AccountRecord]) -> Result<Vec<Date>, StoreError>,
) -> Result<NetWorthData, StoreError> {
    let state = fetch_state(&mut *conn).await?;
    let display = fetch_display_currency(&mut *conn).await?;
    let stale_after_days = fetch_forecast_settings(&mut *conn).await?.stale_after_days;
    let accounts = accounts_in_scope(&mut *conn, scope, true).await?;
    let (rows, firsts) = match state.current_through() {
        Some(through) => {
            let included: Vec<AccountId> = accounts
                .iter()
                .filter(|one| one.include_in_net_worth || one.belongs_to != BelongsTo::Household)
                .map(|one| one.id)
                .collect();
            let every: Vec<AccountId> = accounts.iter().map(|one| one.id).collect();
            let dates = days_by(through, &accounts)?;
            (
                fetch_rows(&mut *conn, &included, &dates, display).await?,
                fetch_firsts(&mut *conn, &every, through).await?,
            )
        }
        None => (Vec::new(), Firsts::default()),
    };
    let codes = codes_of(&accounts, display);
    let coverage = fetch_coverage(&mut *conn, &codes).await?;
    let manual_rates_held = currencies_with_manual_rates(&mut *conn, &codes).await?;
    Ok(NetWorthData {
        state,
        display,
        stale_after_days,
        accounts,
        rows,
        first_on: firsts.first_on,
        with_balance: firsts.with_balance,
        coverage,
        manual_rates_held,
    })
}

impl Store {
    /// The daily table's state.
    ///
    /// # Errors
    ///
    /// Backend failures, including a stored row that no longer parses.
    pub async fn net_worth_state(&self) -> Result<NetWorthState, StoreError> {
        fetch_state(&self.pool).await
    }

    /// Everything a report over `[from, to]` for `scope` reads, seen at one moment.
    /// Rows stop at the last day filled, and while a rebuild is needed there are
    /// none. `accounts`, `rows`, `first_on` and `with_balance` hold only what `scope` covers, and
    /// `state` and the settings are the household's.
    ///
    /// `coverage` and `manual_rates_held` are limited to the currencies of `accounts` and the display currency,
    /// yet it can still depend on an account outside `scope`: a currency is fetched
    /// only when the household needs rates at all (N7), so a hidden account in another
    /// currency can be why a visible currency has an entry, and what it says.
    /// **A caller must not expose `coverage` raw:** it only explains why a rate that a
    /// visible row lacks is missing.
    ///
    /// # Errors
    ///
    /// [`StoreError::Invalid`] for a range past the most points a report answers. That
    /// is checked only here, after the state is read, on `[from, min(to, last day
    /// filled)]`, and not at all while a rebuild is needed or when nothing of the
    /// range is filled. So whether it refuses depends on the table, and a caller whose
    /// refusal must depend on the query alone checks `period_ends` itself first.
    ///
    /// Backend failures, including a row in another display currency than the
    /// setting's, which is corruption: never a number in the wrong units.
    pub async fn net_worth_data(
        &self,
        scope: &AccountScope,
        from: Date,
        to: Date,
        interval: NetWorthInterval,
    ) -> Result<NetWorthData, StoreError> {
        // One read transaction: a fill or a rebuild can't split it.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let data = fetch_net_worth(&mut tx, scope, from, to, interval).await?;
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}

#[cfg(any(test, feature = "testkit"))]
impl Store {
    /// Every row of the table, by account and day. For tests: a read in production
    /// always names its accounts and dates.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn daily_values_for_tests(&self) -> Result<Vec<DailyValue>, StoreError> {
        sqlx::query("SELECT * FROM account_daily_values ORDER BY account_id, on_date")
            .fetch_all(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(daily_value_from_row)
            .collect()
    }

    /// How `SQLite` runs the rows query a report uses, step by step.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn explain_net_worth_rows_for_tests(
        &self,
        accounts: &[AccountId],
        dates: &[Date],
    ) -> Result<Vec<String>, StoreError> {
        rows_query("EXPLAIN QUERY PLAN SELECT *", accounts, dates)
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(|row| crate::convert::text(row, "detail"))
            .collect()
    }
}
