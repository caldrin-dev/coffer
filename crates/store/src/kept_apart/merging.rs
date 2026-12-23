//! What merging and un-merging do to the pairs kept apart. An answer stays tied to the
//! transaction it was given about, so an un-merge can give it back: a record merged in keeps
//! the id of the transaction it was in, and so does the answer.

use coffer_domain::ids::{SourceRecordId, TransactionId};
use jiff::Timestamp;
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;

use crate::convert::{parsed, parsed_opt, time};
use crate::members::expect_one;
use crate::{StoreError, StoreTx};

/// An answer about a transaction, as that one sees it: it isn't the purchase `other` is.
struct Answer {
    other: TransactionId,
    /// The transaction it was given about: this one, or one merged into it.
    given: TransactionId,
    other_given: TransactionId,
    answered_at: Timestamp,
    lapsed: bool,
}

/// A record of a transaction, as what an answer may have been about.
struct Record {
    id: SourceRecordId,
    /// The transaction it was in when answers were given: this one, or one merged into it.
    of: TransactionId,
    joined_at: Timestamp,
}

impl Record {
    /// Whether `answer` was given about a transaction that held this record.
    fn is_behind(&self, answer: &Answer) -> bool {
        self.of == answer.given && self.joined_at <= answer.answered_at
    }
}

/// What an un-merge did to the answers about the transaction it left: the other side of each.
#[derive(Debug, Default)]
pub struct SplitAnswers {
    /// Those now about the new transaction.
    pub moved: Vec<TransactionId>,
    /// Those that lapsed, as they were about neither's records.
    pub lapsed: Vec<TransactionId>,
}

fn sorted(mut ids: Vec<TransactionId>) -> Vec<TransactionId> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

impl StoreTx {
    /// Moves the records of `duplicate` to `target`, which takes on what is remembered of it:
    /// the pairs it is kept apart in, apart from the one with `target`, and that it began as
    /// a hold. Both must exist and be of one account; deleting `duplicate` is the caller's.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn merge_records(
        &mut self,
        duplicate: TransactionId,
        target: TransactionId,
    ) -> Result<(), StoreError> {
        for answer in self.answers_about(duplicate).await? {
            self.forget_answer(duplicate, &answer).await?;
            if answer.other != target {
                self.store_answer(target, &answer).await?;
            }
        }
        sqlx::query(
            "UPDATE transaction_sources SET transaction_id = ?1, \
             merged_from = COALESCE(merged_from, transaction_id) WHERE transaction_id = ?2",
        )
        .bind(target.to_string())
        .bind(duplicate.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let result = sqlx::query(
            "UPDATE transactions SET began_as_hold = MAX(began_as_hold, \
             (SELECT began_as_hold FROM transactions WHERE id = ?2)) WHERE id = ?1",
        )
        .bind(target.to_string())
        .bind(duplicate.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// Moves `source` out of `transaction` into `created`, a new one without records, with
    /// the answers that were about it, standing or lapsed. An answer stays where a record it
    /// was about stays, so it is never on both; one about neither lapses, since nobody gave
    /// it about what is left: its record is gone, or came back under a new id. Where a
    /// merge is undone, what is left isn't known to have begun as a hold.
    ///
    /// # Errors
    ///
    /// `NotFound` if `transaction` has no such record. Otherwise backend failures, or a row
    /// that no longer parses.
    pub async fn split_record(
        &mut self,
        transaction: TransactionId,
        source: SourceRecordId,
        created: TransactionId,
    ) -> Result<SplitAnswers, StoreError> {
        let records = self.records_behind(transaction).await?;
        let (moving, staying): (Vec<_>, Vec<_>) =
            records.into_iter().partition(|record| record.id == source);
        let result = sqlx::query(
            "UPDATE transaction_sources SET transaction_id = ?, merged_from = NULL \
             WHERE id = ? AND transaction_id = ?",
        )
        .bind(created.to_string())
        .bind(source.to_string())
        .bind(transaction.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())?;

        let mut split = SplitAnswers::default();
        for answer in self.answers_about(transaction).await? {
            if staying.iter().any(|record| record.is_behind(&answer)) {
                continue;
            }
            self.forget_answer(transaction, &answer).await?;
            if moving.iter().any(|record| record.is_behind(&answer)) {
                split.moved.push(answer.other);
                let given = created;
                self.store_answer(created, &Answer { given, ..answer })
                    .await?;
            } else {
                if !answer.lapsed {
                    split.lapsed.push(answer.other);
                }
                let lapsed = true;
                self.store_answer(transaction, &Answer { lapsed, ..answer })
                    .await?;
            }
        }
        split.moved = sorted(split.moved);
        split.lapsed = sorted(split.lapsed);

        let mut merged = moving.iter().chain(&staying);
        if merged.any(|record| record.of != transaction) {
            sqlx::query("UPDATE transactions SET began_as_hold = 0 WHERE id = ?")
                .bind(transaction.to_string())
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(split)
    }

    async fn records_behind(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Vec<Record>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, merged_from, joined_at FROM transaction_sources WHERE transaction_id = ?",
        )
        .bind(transaction.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let record = |row: &SqliteRow| {
            Ok(Record {
                id: parsed(row, "id")?,
                of: parsed_opt(row, "merged_from")?.unwrap_or(transaction),
                joined_at: time(row, "joined_at")?,
            })
        };
        rows.iter().map(record).collect()
    }

    async fn answers_about(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Vec<Answer>, StoreError> {
        let rows = sqlx::query(
            "SELECT second_id AS other, first_given AS given, second_given AS other_given, \
             answered_at, lapsed FROM transactions_kept_apart WHERE first_id = ?1 \
             UNION ALL \
             SELECT first_id, second_given, first_given, answered_at, lapsed \
             FROM transactions_kept_apart WHERE second_id = ?1",
        )
        .bind(transaction.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let answer = |row: &SqliteRow| {
            Ok(Answer {
                other: parsed(row, "other")?,
                given: parsed(row, "given")?,
                other_given: parsed(row, "other_given")?,
                answered_at: time(row, "answered_at")?,
                lapsed: row.try_get("lapsed").map_err(StoreError::from_sqlx)?,
            })
        };
        rows.iter().map(answer).collect()
    }

    async fn forget_answer(
        &mut self,
        about: TransactionId,
        answer: &Answer,
    ) -> Result<(), StoreError> {
        let [first, second] = in_order((about, answer.given), (answer.other, answer.other_given));
        let result = sqlx::query(
            "DELETE FROM transactions_kept_apart WHERE first_id = ? AND first_given = ? \
             AND second_id = ? AND second_given = ?",
        )
        .bind(first.0.to_string())
        .bind(first.1.to_string())
        .bind(second.0.to_string())
        .bind(second.1.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    async fn store_answer(
        &mut self,
        about: TransactionId,
        answer: &Answer,
    ) -> Result<(), StoreError> {
        let [first, second] = in_order((about, answer.given), (answer.other, answer.other_given));
        sqlx::query(
            "INSERT INTO transactions_kept_apart (first_id, first_given, second_id, \
             second_given, answered_at, lapsed) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(first.0.to_string())
        .bind(first.1.to_string())
        .bind(second.0.to_string())
        .bind(second.1.to_string())
        .bind(answer.answered_at.as_millisecond())
        .bind(answer.lapsed)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}

/// The two sides of a pair, each with the one its answer was given about, the lesser id first.
fn in_order(
    one: (TransactionId, TransactionId),
    other: (TransactionId, TransactionId),
) -> [(TransactionId, TransactionId); 2] {
    if one.0 < other.0 {
        [one, other]
    } else {
        [other, one]
    }
}
