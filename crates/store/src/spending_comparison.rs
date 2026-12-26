//! What the spending comparison reads (spec §6.9): the spending report's own reads, in one read
//! transaction so that every period is seen at the same moment. The caller reads one stretch of
//! days after the other and keeps only their sums: ten years of transactions never sit in memory.

use std::collections::BTreeSet;

use coffer_domain::fx::RateBook;
use coffer_domain::ids::CategoryId;
use coffer_domain::spending::{SpendingSplit, SpendingUncategorized};
use coffer_domain::spending_comparison::AccountHistory;
use coffer_domain::transfer_rate::CrossCurrencyLink;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{Sqlite, SqliteConnection, Transaction};

use crate::convert::{int, parsed};
use crate::spending::Narrowed;
use crate::spending_sql::{spendable, the_households};
use crate::transfer_rates;
use crate::{SpendingFilter, Store, StoreError, StoreTx};

/// Each of the household's accounts with a posted transaction, whatever it is, with the day of
/// the first and whether spending may be on it.
const HISTORIES: &str = concat!(
    "SELECT account, first_on, spends FROM (SELECT a.id AS account, \
     (SELECT t.posted_on FROM transactions t WHERE t.account_id = a.id AND t.pending = 0 \
      ORDER BY t.posted_on LIMIT 1) AS first_on, \
     (",
    spendable!(),
    " OR EXISTS (SELECT 1 FROM transactions t \
      JOIN transaction_splits s ON s.transaction_id = t.id \
      JOIN categories c ON c.id = s.category_id \
      WHERE t.account_id = a.id AND t.pending = 0 AND c.kind = 'expense')) AS spends \
     FROM accounts a WHERE ",
    the_households!(),
    ") WHERE first_on IS NOT NULL ORDER BY account"
);

const SET_APART: &str = "SELECT id FROM categories WHERE set_apart = 1";

fn history_from_row(row: &SqliteRow) -> Result<AccountHistory, StoreError> {
    Ok(AccountHistory {
        account: parsed(row, "account")?,
        first_on: parsed(row, "first_on")?,
        spends: int(row, "spends")? != 0,
    })
}

/// A spending comparison being read, everything as it was when it began.
#[derive(Debug)]
pub struct SpendingComparisonRead {
    tx: Transaction<'static, Sqlite>,
    filter: SpendingFilter,
    accounts: Vec<AccountHistory>,
    set_apart: BTreeSet<CategoryId>,
}

/// What a period's figures need besides its splits, as [`crate::SpendingData`] has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithoutSplitsData {
    pub uncategorized: Vec<SpendingUncategorized>,
    pub cross_currency_links: Vec<CrossCurrencyLink>,
    pub rates: RateBook,
}

impl Store {
    /// Begins reading a spending comparison narrowed by `filter`.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn read_spending_comparison(
        &self,
        filter: SpendingFilter,
    ) -> Result<SpendingComparisonRead, StoreError> {
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let accounts = sqlx::query(HISTORIES)
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(history_from_row)
            .collect::<Result<_, _>>()?;
        let set_apart = set_apart(&mut tx).await?;
        Ok(SpendingComparisonRead {
            tx,
            filter,
            accounts,
            set_apart,
        })
    }
}

async fn set_apart(conn: &mut SqliteConnection) -> Result<BTreeSet<CategoryId>, StoreError> {
    let rows = sqlx::query(SET_APART)
        .fetch_all(conn)
        .await
        .map_err(StoreError::from_sqlx)?;
    rows.iter().map(|row| parsed(row, "id")).collect()
}

impl StoreTx {
    /// The categories set apart now.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn categories_set_apart(&mut self) -> Result<BTreeSet<CategoryId>, StoreError> {
        set_apart(&mut self.tx).await
    }
}

impl SpendingComparisonRead {
    /// The household's accounts with a posted transaction, ordered by id, whatever the filter.
    #[must_use]
    pub fn accounts(&self) -> &[AccountHistory] {
        &self.accounts
    }

    /// The categories set apart now.
    #[must_use]
    pub fn set_apart(&self) -> &BTreeSet<CategoryId> {
        &self.set_apart
    }

    /// The splits a spending report over `[from, to_exclusive)` reads. Those of a part of these
    /// days are the ones posted in it.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn splits(
        &mut self,
        from: Date,
        to_exclusive: Date,
    ) -> Result<Vec<SpendingSplit>, StoreError> {
        self.narrowed(from, to_exclusive).splits(&mut self.tx).await
    }

    /// The rest of what the figures of `[from, to_exclusive)` need.
    ///
    /// # Errors
    ///
    /// [`StoreError::SumTooLarge`] for a sum too large for the database; backend failures,
    /// including a row that no longer parses.
    pub async fn without_splits(
        &mut self,
        from: Date,
        to_exclusive: Date,
    ) -> Result<WithoutSplitsData, StoreError> {
        let uncategorized = self
            .narrowed(from, to_exclusive)
            .uncategorized(&mut self.tx)
            .await?;
        let (cross_currency_links, rates) =
            transfer_rates::for_report(&mut self.tx, from, to_exclusive).await?;
        Ok(WithoutSplitsData {
            uncategorized,
            cross_currency_links,
            rates,
        })
    }

    fn narrowed(&self, from: Date, to_exclusive: Date) -> Narrowed {
        Narrowed {
            from,
            to_exclusive,
            filter: self.filter,
        }
    }
}
