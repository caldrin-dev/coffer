//! What the spending comparison reads (spec §6.9): the spending report's own read, once for
//! each period, in one read transaction so that every period is seen at the same moment.

use std::collections::BTreeSet;

use coffer_domain::ids::CategoryId;
use jiff::civil::Date;

use crate::convert::{parsed, parsed_opt};
use crate::spending::read;
use crate::spending_sql::the_households;
use crate::{SpendingData, SpendingFilter, Store, StoreError};

/// The day of the first posted transaction on the household's accounts, whatever it is.
const HISTORY_FROM: &str = concat!(
    "SELECT MIN(t.posted_on) AS history_from \
     FROM transactions t JOIN accounts a ON a.id = t.account_id \
     WHERE t.pending = 0 AND ",
    the_households!()
);

const SET_APART: &str = "SELECT id FROM categories WHERE set_apart = 1";

/// Everything a spending comparison reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendingComparisonData<P> {
    /// The day of the first posted transaction on the household's accounts.
    pub history_from: Option<Date>,
    /// The categories set apart now.
    pub set_apart: BTreeSet<CategoryId>,
    /// Each period asked for, with what a spending report over its dates reads; `None` for one
    /// asked for without dates.
    pub periods: Vec<(P, Option<SpendingData>)>,
}

impl Store {
    /// What a spending comparison narrowed by `filter` reads, seen at one moment. `periods`
    /// says which to read once it is told the first day of the history, each with its dates,
    /// the last excluded.
    ///
    /// # Errors
    ///
    /// What `periods` answers; [`StoreError::SumTooLarge`] for a sum too large for the
    /// database; backend failures, including a row that no longer parses.
    pub async fn spending_comparison_data<P, E: From<StoreError>>(
        &self,
        filter: SpendingFilter,
        periods: impl FnOnce(Option<Date>) -> Result<Vec<(P, Option<(Date, Date)>)>, E>,
    ) -> Result<SpendingComparisonData<P>, E> {
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let first = sqlx::query(HISTORY_FROM)
            .fetch_one(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let history_from = parsed_opt(&first, "history_from")?;
        let set_apart = sqlx::query(SET_APART)
            .fetch_all(&mut *tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .iter()
            .map(|row| parsed(row, "id"))
            .collect::<Result<_, StoreError>>()?;
        let mut found = Vec::new();
        for (period, dates) in periods(history_from)? {
            let data = match dates {
                Some((from, to_exclusive)) => {
                    Some(read(&mut tx, from, to_exclusive, filter).await?)
                }
                None => None,
            };
            found.push((period, data));
        }
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(SpendingComparisonData {
            history_from,
            set_apart,
            periods: found,
        })
    }
}
