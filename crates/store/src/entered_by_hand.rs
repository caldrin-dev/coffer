//! Transactions a person entered by hand, beside what banks report (spec §8.4, M9): what is
//! near a reported purchase, the questions open about them, and what one was before a bank's
//! record was merged into it.

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_domain::matching::{Shown, words_of};
use coffer_domain::transactions::{Description, Memo, TransactionOrigin};
use jiff::civil::Date;
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;

use crate::convert::{parsed, text, text_opt};
use crate::members::expect_one;
use crate::{ImportedFields, StoreError, StoreTx};

/// The amounts and ids are passed as one JSON text: a binding may ask about years of them.
/// Naming the origin in the text lets `SQLite` use the partial index of the manual ones.
const ENTERED_NEAR: &str = "SELECT id, posted_on, amount_minor, raw_description, payee \
    FROM transactions WHERE origin = 'manual' AND account_id = ? AND posted_on >= ? \
    AND posted_on <= ? AND amount_minor IN (SELECT value FROM json_each(?))";

const HAS_ENTERED: &str =
    "SELECT EXISTS (SELECT 1 FROM transactions WHERE origin = 'manual' AND account_id = ?)";

/// CROSS JOIN reads the few that changed, never the account they are in. One that a person
/// entered and that holds a bank's record already had its question: it is on neither side.
const SHOWN_NOW: &str = "SELECT t.id AS id, origin, posted_on, amount_minor, raw_description, payee \
    FROM json_each(?) changed CROSS JOIN transactions t ON t.id = changed.value \
    WHERE account_id = ? AND t.id NOT IN (SELECT transaction_id FROM entered_by_hand)";

/// Without those a person entered, as in [`SHOWN_NOW`].
const REPORTED_NEAR: &str = "SELECT id, posted_on, amount_minor, raw_description, payee \
    FROM transactions WHERE origin = 'imported' AND account_id = ? AND posted_on >= ? \
    AND posted_on <= ? AND amount_minor IN (SELECT value FROM json_each(?)) \
    AND id NOT IN (SELECT transaction_id FROM entered_by_hand)";

const QUESTIONS: &str = "SELECT t.id AS entered, d.candidate_id AS other FROM transactions t \
    CROSS JOIN duplicate_candidates d ON d.transaction_id = t.id \
    WHERE t.origin = 'manual' AND t.account_id = ?1 \
    UNION SELECT t.id, d.transaction_id FROM transactions t \
    CROSS JOIN duplicate_candidates d ON d.candidate_id = t.id \
    WHERE t.origin = 'manual' AND t.account_id = ?1";

fn shown(row: &SqliteRow, changed: bool) -> Result<Shown, StoreError> {
    let description = text(row, "raw_description")?;
    let payee = text_opt(row, "payee")?;
    Ok(Shown {
        transaction: parsed(row, "id")?,
        posted_on: parsed(row, "posted_on")?,
        amount_minor: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
        words: words_of([description.as_str()].into_iter().chain(payee.as_deref())),
        changed,
    })
}

impl StoreTx {
    /// Whether `account` has a transaction entered by hand that holds no bank's record.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn has_entered_by_hand(&mut self, account: AccountId) -> Result<bool, StoreError> {
        sqlx::query_scalar(HAS_ENTERED)
            .bind(account.to_string())
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)
    }

    /// The manual transactions of `account` if none of them was ever compared with what a bank
    /// reports, because they were entered before coffer did that (migration 0043). It tells
    /// once: from then on they were.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn take_unasked(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<TransactionId>, StoreError> {
        let taken = sqlx::query("DELETE FROM entered_by_hand_unasked WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        if taken.rows_affected() == 0 {
            return Ok(Vec::new());
        }
        let rows =
            sqlx::query("SELECT id FROM transactions WHERE origin = 'manual' AND account_id = ?")
                .bind(account.to_string())
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "id")).collect()
    }

    /// What those of `ids` in `account` show, each marked changed, with its origin.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn shown_now(
        &mut self,
        account: AccountId,
        ids: &[TransactionId],
    ) -> Result<Vec<(TransactionOrigin, Shown)>, StoreError> {
        let ids: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
        let rows = sqlx::query(SHOWN_NOW)
            .bind(format!("[{}]", ids.join(",")))
            .bind(account.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| Ok((parsed(row, "origin")?, shown(row, true)?)))
            .collect()
    }

    /// What `account`'s transactions of `origin` and one of `amounts` show, posted from `from`
    /// to `to` (both included), each marked unchanged.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn shown_near(
        &mut self,
        account: AccountId,
        origin: TransactionOrigin,
        (from, to): (Date, Date),
        amounts: impl IntoIterator<Item = i64>,
    ) -> Result<Vec<Shown>, StoreError> {
        let amounts: Vec<String> = amounts.into_iter().map(|one| one.to_string()).collect();
        let rows = sqlx::query(match origin {
            TransactionOrigin::Manual => ENTERED_NEAR,
            TransactionOrigin::Imported => REPORTED_NEAR,
        })
        .bind(account.to_string())
        .bind(from.to_string())
        .bind(to.to_string())
        .bind(format!("[{}]", amounts.join(",")))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| shown(row, false)).collect()
    }

    /// The open questions of `account` about a transaction entered by hand that holds no
    /// bank's record: that one, and the other of the pair, whichever lists the other.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn questions_by_hand(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<(TransactionId, TransactionId)>, StoreError> {
        let rows = sqlx::query(QUESTIONS)
            .bind(account.to_string())
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| Ok((parsed(row, "entered")?, parsed(row, "other")?)))
            .collect()
    }

    /// `transaction`, entered by hand, holds a bank's record from now on, so it is an imported
    /// one, and what the person entered is kept.
    ///
    /// # Errors
    ///
    /// `NotFound` if it isn't a manual transaction. Otherwise backend failures.
    pub async fn hand_to_bank(&mut self, transaction: TransactionId) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO entered_by_hand \
             (transaction_id, posted_on, amount_minor, raw_description, memo) \
             SELECT id, posted_on, amount_minor, raw_description, memo FROM transactions \
             WHERE id = ? AND origin = 'manual'",
        )
        .bind(transaction.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let result = sqlx::query(
            "UPDATE transactions SET origin = 'imported' WHERE id = ? AND origin = 'manual'",
        )
        .bind(transaction.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// What the person entered of `transaction`, which holds a bank's record since; `None` for
    /// any other.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn as_entered(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Option<ImportedFields>, StoreError> {
        let row = sqlx::query(
            "SELECT posted_on, amount_minor, raw_description, memo FROM entered_by_hand \
             WHERE transaction_id = ?",
        )
        .bind(transaction.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        row.map(|row| {
            let memo = text_opt(&row, "memo")?;
            let memo = memo.as_deref().map(Memo::parse).transpose();
            Ok(ImportedFields {
                posted_on: parsed(&row, "posted_on")?,
                transacted_on: None,
                pending: false,
                amount_minor: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
                description: Description::parse(&text(&row, "raw_description")?)
                    .map_err(StoreError::backend)?,
                payee: None,
                memo: memo.map_err(StoreError::backend)?,
            })
        })
        .transpose()
    }

    /// `transaction`, entered by hand, holds no bank's record any more: it is a manual one
    /// again. The caller has put back what the person entered.
    ///
    /// # Errors
    ///
    /// `NotFound` if it wasn't entered by hand. Otherwise backend failures.
    pub async fn hand_back(&mut self, transaction: TransactionId) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM entered_by_hand WHERE transaction_id = ?")
            .bind(transaction.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())?;
        let result = sqlx::query(
            "UPDATE transactions SET origin = 'manual', began_as_hold = 0 WHERE id = ?",
        )
        .bind(transaction.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use sqlx::Row as _;

    use super::{ENTERED_NEAR, HAS_ENTERED, QUESTIONS, REPORTED_NEAR, SHOWN_NOW};
    use crate::Store;

    /// What `SQLite` does to answer `statement`, one step a line.
    async fn plan(store: &Store, statement: &'static str, binds: usize) -> String {
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            "EXPLAIN QUERY PLAN {statement}"
        )));
        for _ in 0..binds {
            query = query.bind("[]");
        }
        let rows = query.fetch_all(&store.pool).await.unwrap();
        let steps = rows.iter().map(|row| row.get::<String, _>("detail"));
        steps.collect::<Vec<_>>().join("\n")
    }

    /// The first runs at every sync of an account, the others at one with a new or changed
    /// record of an account that has one entered by hand.
    #[tokio::test]
    async fn what_was_entered_by_hand_is_found_without_reading_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("plan.db")).await.unwrap();
        let near = plan(&store, ENTERED_NEAR, 4).await;
        assert!(
            near.contains(
                "USING INDEX transactions_manual_account_posted \
                 (account_id=? AND posted_on>? AND posted_on<?)"
            ),
            "the near ones: {near}"
        );
        let questions = plan(&store, QUESTIONS, 1).await;
        let through_it = questions.matches("transactions_manual_account_posted");
        assert_eq!(through_it.count(), 2, "the questions: {questions}");
        assert!(!questions.contains("SCAN d"), "the questions: {questions}");
        let any = plan(&store, HAS_ENTERED, 1).await;
        assert!(
            any.contains("transactions_manual_account_posted (account_id=?)"),
            "whether there is one: {any}"
        );
    }

    /// What was reported is read by its days or its ids, and what a person entered of it by its
    /// key, never as a whole.
    #[tokio::test]
    async fn what_was_reported_is_found_without_reading_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("plan.db")).await.unwrap();
        let near = plan(&store, REPORTED_NEAR, 4).await;
        assert!(
            near.contains("(account_id=? AND posted_on>? AND posted_on<?)"),
            "the near ones: {near}"
        );
        let now = plan(&store, SHOWN_NOW, 2).await;
        assert!(
            now.contains("SEARCH t USING INDEX sqlite_autoindex_transactions_1 (id=?)"),
            "those that changed: {now}"
        );
        for read in [near, now] {
            assert!(
                !read.contains("SCAN entered_by_hand"),
                "all entered: {read}"
            );
        }
    }
}
