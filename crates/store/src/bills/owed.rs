//! Which refusals "still owed" made. Said of a bill that a payment closed, it says too that the
//! payment isn't the item's (bill matching design §6), and taking the answer back takes that back.
//! A refusal somebody gave by itself has no date here.

use std::collections::BTreeMap;

use coffer_domain::ids::{PlannedItemId, TransactionId};
use jiff::civil::Date;

use crate::convert::parsed;
use crate::members::expect_one;
use crate::{StoreError, StoreTx};

impl StoreTx {
    /// The payments that "still owed" took off a bill of `item`, each with the bill's date.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn owed_refusals(
        &mut self,
        item: PlannedItemId,
    ) -> Result<BTreeMap<TransactionId, Date>, StoreError> {
        let rows = sqlx::query(
            "SELECT transaction_id, owed_on FROM bill_refusals \
             WHERE item_id = ? AND owed_on NOTNULL",
        )
        .bind(item.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let rows = rows.iter();
        rows.map(|row| Ok((parsed(row, "transaction_id")?, parsed(row, "owed_on")?)))
            .collect()
    }

    /// Says of which bill "still owed" made the refusal of `transaction` for `item`; `None` when it
    /// stands by itself.
    ///
    /// # Errors
    ///
    /// `NotFound` if there is no such refusal.
    pub async fn set_owed_refusal(
        &mut self,
        transaction: TransactionId,
        item: PlannedItemId,
        owed_on: Option<Date>,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE bill_refusals SET owed_on = ? WHERE transaction_id = ? AND item_id = ?",
        )
        .bind(owed_on.map(|on| on.to_string()))
        .bind(transaction.to_string())
        .bind(item.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }
}
