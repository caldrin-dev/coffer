//! The records a sync took for others under a new id, because the bank had given everything one
//! (spec §8.4, M8). Each keeps the id it had as the one it replaces, which is how such a join is
//! known from one a person made, and undone once the bank lists both.

use coffer_domain::ids::{ConnectionId, SourceRecordId};

use crate::members::expect_one;
use crate::{StoreError, StoreTx};

impl StoreTx {
    /// Remembers of each pair of `connection`'s provider ids that the first is the new id of the
    /// second.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn remember_renamed(
        &mut self,
        connection: ConnectionId,
        renamed: &[(&str, &str)],
    ) -> Result<(), StoreError> {
        let pairs = serde_json::to_string(renamed).map_err(StoreError::backend)?;
        // The pairs are materialized so that each one's record is found by the index on both
        // columns. Read straight from `json_each`, `SQLite` goes through every record of the
        // connection and every pair for each.
        sqlx::query(
            "WITH pair(new_id, old_id) AS MATERIALIZED \
             (SELECT value ->> 0, value ->> 1 FROM json_each(?2)) \
             UPDATE transaction_sources SET replaces_provider_txn_id = pair.old_id \
             FROM pair WHERE connection_id = ?1 AND provider_txn_id = pair.new_id",
        )
        .bind(connection.to_string())
        .bind(pairs)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Forgets that `source` is another record under a new id.
    ///
    /// # Errors
    ///
    /// `NotFound` if it does not exist. Otherwise backend failures.
    pub async fn forget_renamed(&mut self, source: SourceRecordId) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transaction_sources SET replaces_provider_txn_id = NULL WHERE id = ?",
        )
        .bind(source.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// Takes from `sources` what they had from the transaction they were wrongly put in: held,
    /// they left none, and what a person said of it is said of the records it keeps.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn part_renamed(&mut self, sources: &[SourceRecordId]) -> Result<(), StoreError> {
        let ids: Vec<String> = sources.iter().map(ToString::to_string).collect();
        let ids = serde_json::to_string(&ids).map_err(StoreError::backend)?;
        for statement in [
            "UPDATE transaction_sources SET left_transaction_id = NULL, left_shown = 0, \
             left_began_as_hold = 0 WHERE id IN (SELECT value FROM json_each(?1))",
            "DELETE FROM kept_apart_records \
             WHERE source_id IN (SELECT value FROM json_each(?1)) \
             AND EXISTS (SELECT 1 FROM kept_apart_records kept \
                 WHERE kept.answer_id = kept_apart_records.answer_id \
                 AND kept.side = kept_apart_records.side \
                 AND kept.source_id NOT IN (SELECT value FROM json_each(?1)))",
        ] {
            sqlx::query(statement)
                .bind(&ids)
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }
}
