//! What the list of what needs a look reads (money redesign §4.6, §10.6): this month's buckets,
//! each currency's thresholds and how many transactions wait for a review, all in one read
//! transaction.

use coffer_domain::plan::Thresholds;
use jiff::civil::Date;

use crate::forecast::read_buckets;
use crate::thresholds::fetch_thresholds;
use crate::transactions::count_matching;
use crate::{BucketsData, ForecastData, MonthsToRead, Store, StoreError, TransactionFilter};

/// Everything the list of what needs a look reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsALookData {
    pub buckets: BucketsData,
    /// As set; a currency missing is at its defaults.
    pub thresholds: Thresholds,
    /// How many transactions the filter given for it matches.
    pub to_review: u64,
    /// How many transactions the filter given for it matches.
    pub possible_duplicates: u64,
}

impl Store {
    /// What the buckets of `today`'s month read, as [`Store::buckets_data`], with the thresholds
    /// and how many transactions match `to_review` and `possible_duplicates`, seen at one moment.
    ///
    /// # Errors
    ///
    /// As [`Store::buckets_data`].
    pub async fn needs_a_look_data(
        &self,
        today: Date,
        months: impl FnOnce(&ForecastData) -> Option<MonthsToRead> + Send,
        to_review: &TransactionFilter,
        possible_duplicates: &TransactionFilter,
    ) -> Result<NeedsALookData, StoreError> {
        // One read transaction: a change committing midway can't make the parts disagree.
        let mut tx = self.pool.begin().await.map_err(StoreError::from_sqlx)?;
        let data = NeedsALookData {
            buckets: read_buckets(&mut tx, today, today, months).await?,
            thresholds: fetch_thresholds(&mut *tx).await?,
            to_review: count_matching(&mut *tx, to_review).await?,
            possible_duplicates: count_matching(&mut *tx, possible_duplicates).await?,
        };
        tx.commit().await.map_err(StoreError::from_sqlx)?;
        Ok(data)
    }
}
