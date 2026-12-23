//! Records of several provider accounts that were in one transaction until a binding took some
//! of them to another account (spec §8.4). Nothing in them may say they are one purchase, as
//! when a person merged them, so it is remembered for when they are in one account again.

use std::collections::HashMap;

use coffer_domain::ids::{AccountId, ProviderAccountId, SourceRecordId, TransactionId};

use crate::convert::parsed;
use crate::{StoreError, StoreTx};

impl StoreTx {
    /// Remember which records of others each held record of `provider_account`, about to be
    /// bound to `account`, was in one transaction with, where that stays in another account
    /// with a record of its own.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn part_from_others(
        &mut self,
        provider_account: ProviderAccountId,
        account: AccountId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR IGNORE INTO parted_records (source_id, other_id) \
             SELECT own.id, other.id FROM transaction_sources own \
             JOIN transactions t ON t.id = own.left_transaction_id \
             JOIN transaction_sources other \
                 ON other.transaction_id = t.id OR other.left_transaction_id = t.id \
             WHERE own.provider_account_ref = ?1 AND other.provider_account_ref <> ?1 \
             AND t.account_id <> ?2 AND EXISTS (SELECT 1 FROM transaction_sources there \
                 WHERE there.transaction_id = t.id)",
        )
        .bind(provider_account.to_string())
        .bind(account.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// For each held record of `provider_account`, the transaction of `account` that a record
    /// it was parted from is in or, held as well, left: each such transaction, which can be
    /// more than one. Not the one it left itself.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn places_of_parted(
        &mut self,
        provider_account: ProviderAccountId,
        account: AccountId,
    ) -> Result<HashMap<SourceRecordId, Vec<TransactionId>>, StoreError> {
        let rows = sqlx::query(
            "WITH pairs AS (SELECT source_id AS own, other_id AS other FROM parted_records \
                 UNION SELECT other_id, source_id FROM parted_records) \
             SELECT own.id AS own, t.id AS place FROM pairs \
             JOIN transaction_sources own ON own.id = pairs.own \
             JOIN transaction_sources other ON other.id = pairs.other \
             JOIN transactions t \
                 ON t.id = COALESCE(other.transaction_id, other.left_transaction_id) \
             WHERE own.provider_account_ref = ? AND own.transaction_id IS NULL \
             AND t.account_id = ? AND t.id IS NOT own.left_transaction_id",
        )
        .bind(provider_account.to_string())
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut places: HashMap<_, Vec<_>> = HashMap::new();
        for row in &rows {
            let own = parsed(row, "own")?;
            places.entry(own).or_default().push(parsed(row, "place")?);
        }
        Ok(places)
    }

    /// The record `replacement` was parted from what `source` was: it is the same purchase,
    /// reported anew.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn parted_like(
        &mut self,
        source: SourceRecordId,
        replacement: SourceRecordId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR IGNORE INTO parted_records (source_id, other_id) \
             SELECT ?2, CASE source_id WHEN ?1 THEN other_id ELSE source_id END \
             FROM parted_records WHERE source_id = ?1 OR other_id = ?1",
        )
        .bind(source.to_string())
        .bind(replacement.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Someone says that `one` and `other` are two purchases: no record of the one is to be
    /// put together with one of the other again.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub(crate) async fn stay_parted(
        &mut self,
        one: TransactionId,
        other: TransactionId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "WITH own AS (SELECT id FROM transaction_sources \
                     WHERE transaction_id = ?1 OR left_transaction_id = ?1), \
                 others AS (SELECT id FROM transaction_sources \
                     WHERE transaction_id = ?2 OR left_transaction_id = ?2) \
             DELETE FROM parted_records WHERE (source_id IN own AND other_id IN others) \
             OR (source_id IN others AND other_id IN own)",
        )
        .bind(one.to_string())
        .bind(other.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
