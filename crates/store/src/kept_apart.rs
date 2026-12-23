//! Pairs of transactions someone said are two purchases, by dismissing a possible
//! duplicate or by un-merging one (spec §8.4), and what matching needs to know before it
//! asks about others of them. A pair has no order: either side finds it, and it is stored
//! once. The answer stands until it lapses, when a provider takes back what it reported of
//! one of the two. Deleting a transaction forgets its pairs.

use std::collections::HashMap;

use coffer_domain::ids::{AccountId, ConnectionId, ProviderAccountId, TransactionId};
use jiff::civil::Date;
use sqlx::Row as _;

use crate::convert::parsed;
use crate::{StoreError, StoreTx};

/// One side of a pair kept apart: `transaction` isn't the purchase `from` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptApart {
    pub transaction: TransactionId,
    pub from: TransactionId,
    /// What the answer rested on is gone, so the pair may be asked about again.
    pub lapsed: bool,
    /// The day and amount `transaction` shows.
    pub posted_on: Date,
    pub amount_minor: i64,
}

impl StoreTx {
    /// Remember that `transaction` is another purchase than each of `others`. A pair
    /// already remembered, from whichever side, stays as it is, and stands again if it had
    /// lapsed.
    ///
    /// # Errors
    ///
    /// [`StoreError::Invalid`] if one is in another account than `transaction`, checked
    /// before any pair is recorded. Otherwise backend failures, including a transaction
    /// that does not exist or is its own pair.
    pub async fn keep_apart(
        &mut self,
        transaction: TransactionId,
        others: &[TransactionId],
    ) -> Result<(), StoreError> {
        self.refuse_across_accounts(transaction, others).await?;
        for other in others {
            sqlx::query(
                "INSERT INTO transactions_kept_apart (first_id, second_id) VALUES (?, ?) \
                 ON CONFLICT (first_id, second_id) DO UPDATE SET lapsed = 0",
            )
            .bind(transaction.min(*other).to_string())
            .bind(transaction.max(*other).to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// Lets every answer about `transaction` lapse. Returns the other side of each that
    /// still stood, in id order.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn lapse_answers(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Vec<TransactionId>, StoreError> {
        let standing = self.kept_apart_from(transaction).await?;
        if !standing.is_empty() {
            sqlx::query(
                "UPDATE transactions_kept_apart SET lapsed = 1 \
                 WHERE first_id = ?1 OR second_id = ?1",
            )
            .bind(transaction.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        Ok(standing)
    }

    /// The transactions `transaction` is kept apart from by an answer that stands, in id
    /// order.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn kept_apart_from(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Vec<TransactionId>, StoreError> {
        let rows = sqlx::query(
            "SELECT second_id AS other FROM transactions_kept_apart \
             WHERE first_id = ?1 AND lapsed = 0 \
             UNION ALL \
             SELECT first_id FROM transactions_kept_apart WHERE second_id = ?1 AND lapsed = 0 \
             ORDER BY other",
        )
        .bind(transaction.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "other")).collect()
    }

    /// Every pair of `account` kept apart, lapsed ones too, once from each side.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn kept_apart(&mut self, account: AccountId) -> Result<Vec<KeptApart>, StoreError> {
        // CROSS JOIN holds SQLite to this order: the pairs are few, the account's
        // transactions many.
        let rows = sqlx::query(
            "SELECT t.id, k.second_id AS other, k.lapsed, t.posted_on, t.amount_minor \
             FROM transactions_kept_apart k CROSS JOIN transactions t ON t.id = k.first_id \
             WHERE t.account_id = ?1 \
             UNION ALL \
             SELECT t.id, k.first_id, k.lapsed, t.posted_on, t.amount_minor \
             FROM transactions_kept_apart k CROSS JOIN transactions t ON t.id = k.second_id \
             WHERE t.account_id = ?1",
        )
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| {
                Ok(KeptApart {
                    transaction: parsed(row, "id")?,
                    from: parsed(row, "other")?,
                    lapsed: row.try_get("lapsed").map_err(StoreError::from_sqlx)?,
                    posted_on: parsed(row, "posted_on")?,
                    amount_minor: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
                })
            })
            .collect()
    }

    /// The day of the latest record of each connection that still reports `account`: one
    /// removed, or bound to it no more, isn't there.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn latest_reported(
        &mut self,
        account: AccountId,
    ) -> Result<HashMap<ConnectionId, Date>, StoreError> {
        let rows = sqlx::query(
            "SELECT connection_id, latest FROM ( \
                 SELECT p.connection_id, (SELECT MAX(s.posted_on) FROM transaction_sources s \
                     WHERE s.provider_account_ref = p.id) AS latest \
                 FROM provider_accounts p JOIN connections c ON c.id = p.connection_id \
                 WHERE p.account_id = ? AND c.status <> 'removed') \
             WHERE latest IS NOT NULL",
        )
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut latest: HashMap<ConnectionId, Date> = HashMap::new();
        for row in &rows {
            let day: Date = parsed(row, "latest")?;
            let known = latest.entry(parsed(row, "connection_id")?).or_insert(day);
            *known = day.max(*known);
        }
        Ok(latest)
    }

    /// The day of the latest record of `provider_account`, if it has any.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn latest_record_of(
        &mut self,
        provider_account: ProviderAccountId,
    ) -> Result<Option<Date>, StoreError> {
        let row = sqlx::query(
            "SELECT posted_on FROM transaction_sources WHERE provider_account_ref = ? \
             ORDER BY posted_on DESC LIMIT 1",
        )
        .bind(provider_account.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        row.map(|row| parsed(&row, "posted_on")).transpose()
    }
}
