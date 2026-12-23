//! Binding a provider account again after it was unbound (spec §8.4): its held records find the
//! transactions they left, which may move to another account, with what someone said of them.

use std::collections::{BTreeMap, HashMap, HashSet};

use coffer_domain::ids::{AccountId, AnswerId, ProviderAccountId, SourceRecordId, TransactionId};
use jiff::Timestamp;
use sqlx::{QueryBuilder, Sqlite};

use crate::convert::parsed;
use crate::members::expect_one;
use crate::transactions::{attach_children, columns, transaction_from_row};
use crate::unbinding::AT_ONCE;
use crate::{StoreError, StoreTx, TransactionRecord};

const AWAITED_BY_OTHERS: &str = "SELECT DISTINCT left_transaction_id FROM transaction_sources \
    WHERE left_transaction_id IS NOT NULL AND provider_account_ref <> ?";

/// The records that left a transaction are read first, through their partial index: they are
/// few, and neither every record nor the account's transactions are. `CROSS JOIN` keeps that
/// order.
const WAITING_FOR_OTHERS: &str = "SELECT DISTINCT t.id AS id FROM transaction_sources s \
    CROSS JOIN transactions t ON t.id = s.left_transaction_id \
    JOIN connections c ON c.id = s.connection_id \
    JOIN provider_accounts other ON other.id = s.provider_account_ref \
    JOIN provider_accounts own ON own.id = ? \
    WHERE s.left_transaction_id IS NOT NULL AND other.id <> own.id \
    AND t.account_id = ? AND c.status <> 'removed' \
    AND NOT (other.connection_id = own.connection_id \
        AND other.last_seen_at < COALESCE( \
            (SELECT max(run.started_at) FROM sync_runs run \
             WHERE run.connection_id = own.connection_id \
             AND run.started_at <= own.first_seen_at), own.first_seen_at)) \
    AND NOT EXISTS (SELECT 1 FROM transaction_sources there WHERE there.transaction_id = t.id)";

const LEFT_WITH: &str = "SELECT s.id AS id FROM transaction_sources own \
    JOIN transaction_sources s ON s.left_transaction_id = own.left_transaction_id \
    AND s.provider_account_ref = own.provider_account_ref AND s.id <> own.id \
    WHERE own.id = ?";

/// Two reads, each through the index of its column.
const POSTED_WHERE_LEFT: &str = "SELECT EXISTS (SELECT 1 FROM transaction_sources own \
        JOIN transaction_sources s ON s.transaction_id = own.left_transaction_id \
        WHERE own.id = ?1 AND s.connection_id = own.connection_id AND s.pending = 0) \
    OR EXISTS (SELECT 1 FROM transaction_sources own \
        JOIN transaction_sources s ON s.left_transaction_id = own.left_transaction_id \
        WHERE own.id = ?1 AND s.connection_id = own.connection_id AND s.pending = 0)";

#[cfg(any(test, feature = "testkit"))]
impl crate::Store {
    /// How `SQLite` runs what every sync with a new record asks about the transactions that
    /// wait for a record, step by step.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn explain_waiting_for_tests(&self) -> Result<Vec<String>, StoreError> {
        self.explain(&[AWAITED_BY_OTHERS, WAITING_FOR_OTHERS]).await
    }

    /// How `SQLite` finds the records of the transaction a held one left, step by step.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn explain_left_with_for_tests(&self) -> Result<Vec<String>, StoreError> {
        self.explain(&[LEFT_WITH, POSTED_WHERE_LEFT]).await
    }

    async fn explain(&self, queries: &[&str]) -> Result<Vec<String>, StoreError> {
        let mut steps = Vec::new();
        for query in queries {
            let explained = format!("EXPLAIN QUERY PLAN {query}");
            let rows = sqlx::query(sqlx::AssertSqlSafe(explained))
                .bind("")
                .bind("")
                .fetch_all(&self.pool)
                .await
                .map_err(StoreError::from_sqlx)?;
            for row in &rows {
                steps.push(crate::convert::text(row, "detail")?);
            }
        }
        Ok(steps)
    }
}

impl StoreTx {
    /// Those of `ids` that exist, each with everything it holds. For a binding, which holds
    /// the write lock for years of them: one at a time, each takes five statements.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn transactions_by_id(
        &mut self,
        ids: &[TransactionId],
    ) -> Result<HashMap<TransactionId, TransactionRecord>, StoreError> {
        let mut found = HashMap::with_capacity(ids.len());
        for some in ids.chunks(AT_ONCE) {
            let mut query = QueryBuilder::<Sqlite>::new(concat!(
                "SELECT ",
                columns!(),
                " FROM transactions WHERE id IN ("
            ));
            let mut separated = query.separated(", ");
            for id in some {
                separated.push_bind(id.to_string());
            }
            separated.push_unseparated(")");
            let rows = query
                .build()
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
            let mut records = rows
                .iter()
                .map(transaction_from_row)
                .collect::<Result<Vec<_>, _>>()?;
            attach_children(&mut self.tx, &mut records).await?;
            found.extend(records.into_iter().map(|record| (record.id, record)));
        }
        Ok(found)
    }

    /// For each of `candidates` that a transaction lists as one it may duplicate, those that
    /// do, in id order: [`StoreTx::listed_as_candidate`] of many.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn listing_as_candidates(
        &mut self,
        candidates: &[TransactionId],
    ) -> Result<HashMap<TransactionId, Vec<TransactionId>>, StoreError> {
        let mut listing: HashMap<TransactionId, Vec<TransactionId>> = HashMap::new();
        for some in candidates.chunks(AT_ONCE) {
            let mut query = QueryBuilder::<Sqlite>::new(
                "SELECT candidate_id, transaction_id FROM duplicate_candidates \
                 WHERE candidate_id IN (",
            );
            let mut separated = query.separated(", ");
            for id in some {
                separated.push_bind(id.to_string());
            }
            separated.push_unseparated(") ORDER BY transaction_id");
            let rows = query
                .build()
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
            for row in &rows {
                let its = listing.entry(parsed(row, "candidate_id")?).or_default();
                its.push(parsed(row, "transaction_id")?);
            }
        }
        Ok(listing)
    }

    /// The held records of `provider_account` that say what the transaction they left shows,
    /// or that have changed since: put back, they are what it shows.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn shown_when_left(
        &mut self,
        provider_account: ProviderAccountId,
    ) -> Result<HashSet<SourceRecordId>, StoreError> {
        let rows = sqlx::query(
            "SELECT id FROM transaction_sources WHERE provider_account_ref = ? AND left_shown = 1",
        )
        .bind(provider_account.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "id")).collect()
    }

    /// The held record `source` is what the transaction it left shows once it is back: of
    /// those of its provider account that left it, it changed last.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn show_when_back(&mut self, source: SourceRecordId) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE transaction_sources SET left_shown = (id = ?1) \
             WHERE (provider_account_ref, left_transaction_id) = \
                 (SELECT provider_account_ref, left_transaction_id \
                  FROM transaction_sources WHERE id = ?1)",
        )
        .bind(source.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// The other held records of `source`'s provider account that left the transaction it
    /// left. None if it left none.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn left_with(
        &mut self,
        source: SourceRecordId,
    ) -> Result<Vec<SourceRecordId>, StoreError> {
        let rows = sqlx::query(LEFT_WITH)
            .bind(source.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "id")).collect()
    }

    /// Whether the transaction the held record `source` left has a posted record of its
    /// connection, or had one that is held too.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn is_posted_where_left(
        &mut self,
        source: SourceRecordId,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar(POSTED_WHERE_LEFT)
            .bind(source.to_string())
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)
    }

    /// The held record `replacement` left the transaction `source` left, if any, and is what
    /// that shows once it is back: their provider names the one as the other's earlier form.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn leave_as(
        &mut self,
        source: SourceRecordId,
        replacement: SourceRecordId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE transaction_sources \
             SET (left_transaction_id, left_began_as_hold, took_hold) = \
             (SELECT left_transaction_id, left_began_as_hold, \
                  left_began_as_hold = 1 AND NOT EXISTS (SELECT 1 FROM transaction_sources other \
                      WHERE other.transaction_id = earlier.left_transaction_id) \
              FROM transaction_sources earlier WHERE id = ?) \
             WHERE id = ? AND transaction_id IS NULL",
        )
        .bind(source.to_string())
        .bind(replacement.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        self.parted_like(source, replacement).await?;
        self.show_when_back(replacement).await
    }

    /// `transaction` began as a hold if it had when a record of `provider_account` left it,
    /// which is about to be put back.
    ///
    /// # Errors
    ///
    /// `NotFound` if it does not exist. Otherwise backend failures.
    pub async fn take_back_hold(
        &mut self,
        transaction: TransactionId,
        provider_account: ProviderAccountId,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transactions SET began_as_hold = MAX(began_as_hold, EXISTS ( \
                 SELECT 1 FROM transaction_sources WHERE left_transaction_id = ?1 \
                 AND provider_account_ref = ?2 AND left_began_as_hold = 1)) WHERE id = ?1",
        )
        .bind(transaction.to_string())
        .bind(provider_account.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// `transaction`, just made from the held record `source`, began as a hold if the one that
    /// record left had.
    ///
    /// # Errors
    ///
    /// `NotFound` if it does not exist. Otherwise backend failures.
    pub async fn begin_as_left(
        &mut self,
        transaction: TransactionId,
        source: SourceRecordId,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transactions SET began_as_hold = MAX(began_as_hold, EXISTS ( \
                 SELECT 1 FROM transaction_sources WHERE id = ?2 \
                 AND left_began_as_hold = 1)) WHERE id = ?1",
        )
        .bind(transaction.to_string())
        .bind(source.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// The transactions that a held record of another provider account than
    /// `provider_account` left.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn awaited_by_others(
        &mut self,
        provider_account: ProviderAccountId,
    ) -> Result<HashSet<TransactionId>, StoreError> {
        let rows = sqlx::query(AWAITED_BY_OTHERS)
            .bind(provider_account.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| parsed(row, "left_transaction_id"))
            .collect()
    }

    /// The transactions of `account` without a record that wait for one another provider
    /// account than `provider_account` holds. A removed connection's can't come back. Nor does
    /// it wait for one that the connection had stopped listing when it first listed
    /// `provider_account`: that is the same bank account under a new id. Two that a fetch
    /// lists together are two.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn waiting_for_others(
        &mut self,
        provider_account: ProviderAccountId,
        account: AccountId,
    ) -> Result<HashSet<TransactionId>, StoreError> {
        let rows = sqlx::query(WAITING_FOR_OTHERS)
            .bind(provider_account.to_string())
            .bind(account.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "id")).collect()
    }

    /// The transaction the held record `source` left, if any, won't get it back: see
    /// [`StoreTx::left_behind`].
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn leave_behind(&mut self, source: SourceRecordId) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR IGNORE INTO transactions_left_behind (provider_account_ref, transaction_id) \
             SELECT provider_account_ref, left_transaction_id FROM transaction_sources \
             WHERE id = ? AND left_transaction_id IS NOT NULL",
        )
        .bind(source.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// How many transactions lost the held record of `provider_account` that left them, taken
    /// back by the provider or gone to an account of another currency, and have no record nor
    /// any that left them. Those that got one back are forgotten.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn left_behind(
        &mut self,
        provider_account: ProviderAccountId,
    ) -> Result<u32, StoreError> {
        sqlx::query(
            "DELETE FROM transactions_left_behind WHERE provider_account_ref = ? \
             AND EXISTS (SELECT 1 FROM transaction_sources s \
                 WHERE s.transaction_id = transactions_left_behind.transaction_id)",
        )
        .bind(provider_account.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        sqlx::query_scalar(
            "SELECT count(*) FROM transactions_left_behind b WHERE b.provider_account_ref = ? \
             AND NOT EXISTS (SELECT 1 FROM transaction_sources s \
                 WHERE s.left_transaction_id = b.transaction_id)",
        )
        .bind(provider_account.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)
    }

    /// Move a transaction without records to `account`, with all it holds. The caller has
    /// checked its currency and the other leg of its transfer link, and drops the questions
    /// it leaves across two accounts.
    ///
    /// # Errors
    ///
    /// `NotFound` if there is no such transaction, or it holds a record; backend failures.
    pub async fn move_transaction(
        &mut self,
        id: TransactionId,
        account: AccountId,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transactions SET account_id = ?2, updated_at = ?3 WHERE id = ?1 \
             AND NOT EXISTS (SELECT 1 FROM transaction_sources WHERE transaction_id = ?1)",
        )
        .bind(id.to_string())
        .bind(account.to_string())
        .bind(now.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// The answers given about `transaction` while it had no record are about the records it
    /// has now: the caller has just put back those that left it.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn answers_are_about_records(
        &mut self,
        transaction: TransactionId,
    ) -> Result<(), StoreError> {
        for statement in [
            "INSERT INTO kept_apart_records \
             (answer_id, account_id, side, transaction_id, source_id) \
             SELECT k.answer_id, k.account_id, k.side, k.transaction_id, s.id \
             FROM kept_apart_records k \
             JOIN transaction_sources s ON s.transaction_id = k.transaction_id \
             WHERE k.transaction_id = ? AND k.source_id IS NULL",
            "DELETE FROM kept_apart_records WHERE transaction_id = ? AND source_id IS NULL",
        ] {
            sqlx::query(statement)
                .bind(transaction.to_string())
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// Each side of an answer that is now whole in `account`, which `provider_account` was
    /// just bound to, is one of that account. An answer counts while both its sides are of
    /// one account, so one whose other side stayed elsewhere waits, unchanged, for it.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn answers_follow(
        &mut self,
        provider_account: ProviderAccountId,
        account: AccountId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE kept_apart_records SET account_id = ?1 WHERE account_id <> ?1 \
             AND (answer_id, side) IN ( \
                 SELECT k.answer_id, k.side FROM kept_apart_records k \
                 JOIN transaction_sources s ON s.id = k.source_id \
                 WHERE s.provider_account_ref = ?2 \
                 UNION SELECT k.answer_id, k.side FROM kept_apart_records k \
                 JOIN transactions t ON t.id = k.transaction_id \
                 WHERE k.source_id IS NULL AND t.account_id = ?1) \
             AND (answer_id, side) NOT IN ( \
                 SELECT k.answer_id, k.side FROM kept_apart_records k \
                 LEFT JOIN transaction_sources s ON s.id = k.source_id \
                 LEFT JOIN transactions t ON t.id = CASE WHEN k.source_id IS NULL \
                     THEN k.transaction_id ELSE s.transaction_id END \
                 WHERE t.account_id IS NOT ?1)",
        )
        .bind(account.to_string())
        .bind(provider_account.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// For each held record of `provider_account`, the transactions someone said are another
    /// purchase than it: those that a record on the other side of an answer is in, or left.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn told_apart_from_held(
        &mut self,
        provider_account: ProviderAccountId,
    ) -> Result<HashMap<SourceRecordId, Vec<TransactionId>>, StoreError> {
        let rows = sqlx::query(
            "SELECT DISTINCT source, place FROM ( \
                 SELECT own.id AS source, own.left_transaction_id AS own_place, \
                     CASE WHEN other.source_id IS NULL THEN other.transaction_id \
                         ELSE COALESCE(s.transaction_id, s.left_transaction_id) END AS place \
                 FROM transaction_sources own \
                 JOIN kept_apart_records mine ON mine.source_id = own.id \
                 JOIN kept_apart_records other ON other.answer_id = mine.answer_id \
                     AND other.side <> mine.side \
                 LEFT JOIN transaction_sources s ON s.id = other.source_id \
                 WHERE own.provider_account_ref = ? AND own.transaction_id IS NULL) \
             WHERE place IS NOT NULL AND place IS NOT own_place ORDER BY source, place",
        )
        .bind(provider_account.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut apart: HashMap<SourceRecordId, Vec<TransactionId>> = HashMap::new();
        for row in &rows {
            let from = apart.entry(parsed(row, "source")?).or_default();
            from.push(parsed(row, "place")?);
        }
        Ok(apart)
    }

    /// Every transaction someone said is another purchase than some other, whether that one is
    /// in its account, in another, waiting for its records or gone since: a record of it, or
    /// one that left it, is on one side of an answer and those of the other side aren't here.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn told_apart_from_any(&mut self) -> Result<HashSet<TransactionId>, StoreError> {
        let rows = sqlx::query(
            "WITH sides AS ( \
                 SELECT k.answer_id, k.side, CASE WHEN k.source_id IS NULL THEN k.transaction_id \
                     ELSE COALESCE(s.transaction_id, s.left_transaction_id) END AS place \
                 FROM kept_apart_records k LEFT JOIN transaction_sources s ON s.id = k.source_id) \
             SELECT DISTINCT one.place AS place FROM sides one \
             JOIN sides other ON other.answer_id = one.answer_id AND other.side <> one.side \
             WHERE one.place IS NOT NULL AND other.place IS NOT one.place",
        )
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "place")).collect()
    }

    /// Forget the answers that the held record `source` is another purchase than a record
    /// still in the transaction it left, or that left it too. Someone merged the two after
    /// answering, and `source` is about to go elsewhere: apart again, but not said to be two.
    /// Returns each answer forgotten, with the records of its other side, for the caller to
    /// audit.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn forget_answers_merged_since(
        &mut self,
        source: SourceRecordId,
    ) -> Result<BTreeMap<AnswerId, Vec<SourceRecordId>>, StoreError> {
        let rows = sqlx::query(
            "SELECT other.answer_id, other.source_id FROM transaction_sources own \
             JOIN kept_apart_records mine ON mine.source_id = own.id \
             JOIN kept_apart_records other ON other.answer_id = mine.answer_id \
                 AND other.side <> mine.side \
             WHERE own.id = ? AND other.source_id IS NOT NULL AND EXISTS ( \
                 SELECT 1 FROM kept_apart_records there \
                 JOIN transaction_sources s ON s.id = there.source_id \
                 WHERE there.answer_id = mine.answer_id AND there.side <> mine.side \
                 AND COALESCE(s.transaction_id, s.left_transaction_id) = own.left_transaction_id) \
             ORDER BY other.answer_id, other.source_id",
        )
        .bind(source.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut forgotten: BTreeMap<AnswerId, Vec<SourceRecordId>> = BTreeMap::new();
        for row in &rows {
            let others = forgotten.entry(parsed(row, "answer_id")?).or_default();
            others.push(parsed(row, "source_id")?);
        }
        for answer in forgotten.keys() {
            sqlx::query("DELETE FROM kept_apart_records WHERE answer_id = ?")
                .bind(answer.to_string())
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(forgotten)
    }
}
