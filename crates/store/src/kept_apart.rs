//! What someone said are two purchases, by dismissing a possible duplicate or by un-merging
//! one (spec §8.4), and what matching needs to know before it asks about others.
//!
//! An answer is about the provider records each side held when it was given. It stands while
//! each side's are all in one transaction, and the two in different ones. That is worked out
//! when it is read: merging and un-merging change nothing here, and a record deleted ends it.

use std::collections::{HashMap, HashSet};

use coffer_domain::ids::{
    AccountId, AnswerId, ConnectionId, ProviderAccountId, SourceRecordId, TransactionId,
};
use jiff::civil::Date;
use sqlx::{QueryBuilder, Row as _, Sqlite};

use crate::convert::parsed;
use crate::members::expect_one;
use crate::{StoreError, StoreTx};

/// Starts a query with `sides`: where each record of an answer's side is or, held, left, or the
/// transaction it was in when that isn't known any more.
macro_rules! told_sides {
    () => {
        "WITH sides AS (SELECT k.answer_id, k.side, COALESCE(s.transaction_id, \
             s.left_transaction_id, k.transaction_id) AS place FROM kept_apart_records k \
             LEFT JOIN transaction_sources s ON s.id = k.source_id) "
    };
}

type Query<'q> = sqlx::query::Query<'q, Sqlite, sqlx::sqlite::SqliteArguments>;

/// The answers that `$these` picks of the account `?1`, with the records `?2` taken as deleted:
/// see [`StoreTx::kept_apart`].
///
/// A side that had no record is lost once it has one: nobody has said what that is. `ended` counts
/// the records lost for good: not those held since they left a transaction. CROSS JOIN holds
/// `SQLite` to this order: the answers are few, the account's transactions many.
macro_rules! told {
    ($these:literal) => {
        concat!(
            "WITH sides AS ( \
                 SELECT k.answer_id, k.side, \
                     COALESCE(MIN(COALESCE(s.transaction_id, s.left_transaction_id)), \
                         MIN(k.transaction_id)) AS place, \
                     SUM(CASE WHEN k.source_id IS NULL THEN EXISTS (SELECT 1 \
                             FROM transaction_sources n WHERE n.transaction_id = k.transaction_id) \
                         ELSE s.transaction_id IS NULL \
                             OR s.id IN (SELECT value FROM json_each(?2)) END) AS lost, \
                     SUM(CASE WHEN k.source_id IS NULL THEN EXISTS (SELECT 1 \
                             FROM transaction_sources n WHERE n.transaction_id = k.transaction_id) \
                         ELSE COALESCE(s.transaction_id, s.left_transaction_id) IS NULL \
                             OR s.id IN (SELECT value FROM json_each(?2)) END) AS ended \
                 FROM kept_apart_records k LEFT JOIN transaction_sources s ON s.id = k.source_id \
                 WHERE ",
            $these,
            " GROUP BY k.answer_id, k.side \
                 HAVING COUNT(DISTINCT COALESCE(s.transaction_id, s.left_transaction_id)) < 2), \
             known AS (SELECT *, lost > 0 AND ended = 0 AND NOT EXISTS (SELECT 1 \
                     FROM transaction_sources n WHERE n.transaction_id = place \
                     AND n.id NOT IN (SELECT value FROM json_each(?2))) AS held \
                 FROM sides) \
             SELECT one.answer_id, one.place AS id, other.place AS other, \
                 t.posted_on, t.amount_minor, \
                 one.lost + other.lost > 0 AND (one.lost = 0 OR one.held) \
                     AND (other.lost = 0 OR other.held) AS waits, \
                 one.lost + other.lost = 0 AS whole, \
                 EXISTS (SELECT 1 FROM duplicate_candidates c \
                     WHERE (c.transaction_id = one.place AND c.candidate_id = other.place) \
                     OR (c.transaction_id = other.place AND c.candidate_id = one.place)) AS open \
             FROM known one JOIN known other ON other.answer_id = one.answer_id \
                 AND other.side <> one.side AND other.place <> one.place \
             CROSS JOIN transactions t ON t.id = one.place AND t.account_id = ?1 \
             WHERE EXISTS (SELECT 1 FROM transactions o \
                 WHERE o.id = other.place AND o.account_id = ?1)"
        )
    };
}

const OF_ACCOUNT: &str = told!("k.account_id = ?1");

/// Those about a record of one of `?3`, or that left it, or about one that held none.
const OF_TRANSACTIONS: &str = told!(
    "k.answer_id IN (SELECT a.answer_id FROM json_each(?3) one \
         CROSS JOIN transaction_sources r ON r.transaction_id = one.value \
         CROSS JOIN kept_apart_records a ON a.source_id = r.id \
     UNION SELECT a.answer_id FROM json_each(?3) one \
         CROSS JOIN transaction_sources r ON r.left_transaction_id = one.value \
         CROSS JOIN kept_apart_records a ON a.source_id = r.id \
     UNION SELECT a.answer_id FROM json_each(?3) one \
         CROSS JOIN kept_apart_records a ON a.transaction_id = one.value \
         WHERE a.source_id IS NULL)"
);

/// One side of an answer: `transaction` isn't the purchase `from` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptApart {
    pub answer: AnswerId,
    pub transaction: TransactionId,
    pub from: TransactionId,
    /// The answer stands. Otherwise a record it was about is gone, or the two are an open
    /// question, and these are the transactions the two were.
    pub stands: bool,
    /// It doesn't stand only because the records of a side are all held, since their provider
    /// account was unbound: it stands again once they are back.
    pub waits: bool,
    /// It doesn't stand only because the two are an open question, as one that a merge brought to
    /// a purchase with a question of its own.
    pub asked: bool,
    /// The day and amount `transaction` shows.
    pub posted_on: Date,
    pub amount_minor: i64,
}

impl StoreTx {
    /// Refuses a pair of `transaction` and one of `others` in another account.
    ///
    /// The paths that change the other side of a pair (dismissing, merging,
    /// dropping a stale candidate) check access to one account only, so a pair
    /// never spans two.
    pub(crate) async fn refuse_across_accounts(
        &mut self,
        transaction: TransactionId,
        others: &[TransactionId],
    ) -> Result<(), StoreError> {
        if others.is_empty() {
            return Ok(());
        }
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT count(*) FROM transactions AS other, transactions AS own \
             WHERE own.id = ",
        );
        query
            .push_bind(transaction.to_string())
            .push(" AND other.account_id != own.account_id AND other.id IN (");
        let mut ids = query.separated(", ");
        for other in others {
            ids.push_bind(other.to_string());
        }
        query.push(")");
        let (mismatched,): (i64,) = query
            .build_query_as()
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        if mismatched > 0 {
            return Err(StoreError::Invalid(
                "duplicate candidates are within one account",
            ));
        }
        Ok(())
    }

    /// Remember that `transaction`, as the records it holds, is another purchase than each of
    /// `others`. A pair with an answer that stands, from whichever side, keeps that one.
    ///
    /// # Errors
    ///
    /// [`StoreError::Invalid`] if one is `transaction` or in another account than it, checked
    /// before any answer is recorded; `NotFound` for a transaction that does not exist.
    /// Otherwise backend failures.
    pub async fn keep_apart(
        &mut self,
        transaction: TransactionId,
        others: &[TransactionId],
    ) -> Result<(), StoreError> {
        let account = self.get_transaction(transaction).await?.account;
        let one = [(transaction, others.to_vec())];
        self.keep_each_apart(account, &one).await
    }

    /// [`StoreTx::keep_apart`] of each of `these`, transactions of `account`, and the others
    /// beside it. The answers about these are read once for them all.
    ///
    /// # Errors
    ///
    /// Those of [`StoreTx::keep_apart`].
    pub async fn keep_each_apart(
        &mut self,
        account: AccountId,
        these: &[(TransactionId, Vec<TransactionId>)],
    ) -> Result<(), StoreError> {
        for (transaction, others) in these {
            if others.contains(transaction) {
                return Err(StoreError::Invalid("a transaction is one purchase"));
            }
            self.refuse_across_accounts(*transaction, others).await?;
        }
        let pairs = these
            .iter()
            .flat_map(|(one, others)| others.iter().map(|other| (*one, *other)));
        let pairs: Vec<(TransactionId, TransactionId)> = pairs.collect();
        if pairs.is_empty() {
            return Ok(());
        }
        for (one, other) in &pairs {
            self.stay_parted(*one, *other).await?;
        }
        let ones: Vec<TransactionId> = these.iter().map(|(one, _)| *one).collect();
        let told = self.kept_apart_about(account, &ones).await?.into_iter();
        let told = told.filter(|side| side.stands);
        // Each is there from both sides.
        let mut known: HashSet<_> = told.map(|side| (side.transaction, side.from)).collect();
        for (transaction, other) in pairs {
            if !known.insert((transaction, other)) {
                continue;
            }
            known.insert((other, transaction));
            let answer = AnswerId::new();
            for (side, of) in [(1, transaction), (2, other)] {
                let result = sqlx::query(
                    "INSERT INTO kept_apart_records \
                     (answer_id, account_id, side, transaction_id, source_id) \
                     SELECT ?1, t.account_id, ?2, t.id, s.id FROM transactions t \
                     LEFT JOIN transaction_sources s ON s.transaction_id = t.id WHERE t.id = ?3",
                )
                .bind(answer.to_string())
                .bind(side)
                .bind(of.to_string())
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
                if result.rows_affected() == 0 {
                    return Err(StoreError::NotFound);
                }
            }
        }
        Ok(())
    }

    /// The answers about `source`, and the questions written down about it, are about
    /// `replacement` from now on: their provider names the one as the other's earlier form.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn follow_replacement(
        &mut self,
        source: SourceRecordId,
        replacement: SourceRecordId,
    ) -> Result<(), StoreError> {
        for statement in [
            "UPDATE kept_apart_records SET source_id = ? WHERE source_id = ?",
            "UPDATE noted_questions SET source_id = ? WHERE source_id = ?",
        ] {
            sqlx::query(statement)
                .bind(replacement.to_string())
                .bind(source.to_string())
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// The records that name what `named` is as their earlier form, though someone said their
    /// transaction is another purchase than the one `named` is in, each with that one. A held
    /// record counts where it left. None of two that a person merged since.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn told_apart_naming(
        &mut self,
        named: SourceRecordId,
    ) -> Result<Vec<(SourceRecordId, TransactionId)>, StoreError> {
        let rows = sqlx::query(concat!(
            told_sides!(),
            "SELECT DISTINCT bill.id AS bill, own.place AS place FROM transaction_sources named \
             JOIN sides own ON own.place = COALESCE(named.transaction_id, named.left_transaction_id) \
             JOIN sides other ON other.answer_id = own.answer_id AND other.side <> own.side \
                 AND other.place <> own.place \
             JOIN transaction_sources bill ON bill.transaction_id = other.place \
                 OR bill.left_transaction_id = other.place \
             WHERE named.id = ? AND bill.connection_id = named.connection_id \
             AND bill.replaces_provider_txn_id = named.provider_txn_id ORDER BY bill.id"
        ))
        .bind(named.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| Ok((parsed(row, "bill")?, parsed(row, "place")?)))
            .collect()
    }

    /// The transactions someone said are another purchase than the record `source`, but for
    /// one it was merged with since.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn told_apart_from_record(
        &mut self,
        source: SourceRecordId,
    ) -> Result<Vec<TransactionId>, StoreError> {
        let rows = sqlx::query(concat!(
            told_sides!(),
            "SELECT DISTINCT other.place AS place FROM kept_apart_records mine \
             JOIN transaction_sources own ON own.id = mine.source_id \
             JOIN sides other ON other.answer_id = mine.answer_id AND other.side <> mine.side \
             WHERE mine.source_id = ? AND other.place \
                 IS NOT COALESCE(own.transaction_id, own.left_transaction_id) ORDER BY place"
        ))
        .bind(source.to_string())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "place")).collect()
    }

    /// What someone said of `source` is said of `replacement` too, the same purchase under a
    /// new id: every answer, or only those that tell it from the transaction `from`. The
    /// answers about `source` stay, and end with it.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn tell_of_too(
        &mut self,
        source: SourceRecordId,
        replacement: SourceRecordId,
        from: Option<TransactionId>,
    ) -> Result<(), StoreError> {
        let rows = sqlx::query(concat!(
            told_sides!(),
            "SELECT DISTINCT mine.answer_id AS answer FROM kept_apart_records mine \
             JOIN sides other ON other.answer_id = mine.answer_id AND other.side <> mine.side \
             WHERE mine.source_id = ?1 AND (?3 IS NULL OR other.place = ?3) \
             AND NOT EXISTS (SELECT 1 FROM kept_apart_records k \
                 WHERE k.answer_id = mine.answer_id AND k.source_id = ?2) ORDER BY answer"
        ))
        .bind(source.to_string())
        .bind(replacement.to_string())
        .bind(from.map(|from| from.to_string()))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        for row in &rows {
            let answer: AnswerId = parsed(row, "answer")?;
            sqlx::query(
                "INSERT INTO kept_apart_records \
                 (answer_id, account_id, side, transaction_id, source_id) \
                 SELECT ?1, account_id, side, transaction_id, \
                     CASE source_id WHEN ?2 THEN ?3 ELSE source_id END \
                 FROM kept_apart_records WHERE answer_id = ?4",
            )
            .bind(AnswerId::new().to_string())
            .bind(source.to_string())
            .bind(replacement.to_string())
            .bind(answer.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// The transactions `transaction` is kept apart from by an answer that stands, in id
    /// order.
    ///
    /// # Errors
    ///
    /// `NotFound` if it does not exist. Otherwise backend failures.
    pub async fn kept_apart_from(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Vec<TransactionId>, StoreError> {
        self.others_told(transaction, |side| side.stands).await
    }

    /// The transactions `transaction` was told apart from, in id order: by an answer that
    /// stands, or that waits for held records.
    ///
    /// # Errors
    ///
    /// `NotFound` if it does not exist. Otherwise backend failures.
    pub async fn told_apart_from(
        &mut self,
        transaction: TransactionId,
    ) -> Result<Vec<TransactionId>, StoreError> {
        let told = |side: &KeptApart| side.stands || side.waits;
        self.others_told(transaction, told).await
    }

    async fn others_told(
        &mut self,
        transaction: TransactionId,
        counts: impl Fn(&KeptApart) -> bool,
    ) -> Result<Vec<TransactionId>, StoreError> {
        let account = self.get_transaction(transaction).await?.account;
        let sides = self.kept_apart_about(account, &[transaction]).await?;
        let own = sides
            .into_iter()
            .filter(|side| side.transaction == transaction && counts(side));
        let mut others: Vec<TransactionId> = own.map(|side| side.from).collect();
        others.sort_unstable();
        others.dedup();
        Ok(others)
    }

    /// Every answer of `account` about two transactions there are, once from each side, with
    /// the records `gone` taken as deleted. One that doesn't stand is among them while each
    /// side is still known: by what is left of its records or, without any, as the
    /// transaction it was. None stands while a question about the two is open: one a merge
    /// brought to a transaction with a question of its own waits until that is gone.
    ///
    /// A held record counts where it left, which a merge may have changed since the answer.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn kept_apart(
        &mut self,
        account: AccountId,
        gone: &[&HashSet<SourceRecordId>],
    ) -> Result<Vec<KeptApart>, StoreError> {
        let gone: Vec<&SourceRecordId> = gone.iter().copied().flatten().collect();
        let gone = serde_json::to_string(&gone).map_err(StoreError::backend)?;
        let told = sqlx::query(OF_ACCOUNT).bind(account.to_string()).bind(gone);
        self.fetch_told(told).await
    }

    /// Those of [`StoreTx::kept_apart`] that are about any of `transactions`, read without the
    /// account's others.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn kept_apart_about(
        &mut self,
        account: AccountId,
        transactions: &[TransactionId],
    ) -> Result<Vec<KeptApart>, StoreError> {
        let about = serde_json::to_string(transactions).map_err(StoreError::backend)?;
        let told = sqlx::query(OF_TRANSACTIONS).bind(account.to_string());
        let mut told = self.fetch_told(told.bind("[]").bind(about)).await?;
        // An answer about a record that is elsewhere by now may be about two others.
        let its = |one: &KeptApart| [one.transaction, one.from];
        told.retain(|side| its(side).iter().any(|one| transactions.contains(one)));
        Ok(told)
    }

    async fn fetch_told(&mut self, told: Query<'_>) -> Result<Vec<KeptApart>, StoreError> {
        let rows = told.fetch_all(&mut *self.tx).await;
        let rows = rows.map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| {
                let whole: bool = row.try_get("whole").map_err(StoreError::from_sqlx)?;
                let open: bool = row.try_get("open").map_err(StoreError::from_sqlx)?;
                Ok(KeptApart {
                    answer: parsed(row, "answer_id")?,
                    transaction: parsed(row, "id")?,
                    from: parsed(row, "other")?,
                    stands: whole && !open,
                    asked: whole && open,
                    waits: row.try_get("waits").map_err(StoreError::from_sqlx)?,
                    posted_on: parsed(row, "posted_on")?,
                    amount_minor: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
                })
            })
            .collect()
    }

    /// The records that each of `answers`, about transactions of `account`, is about, of both its
    /// sides. A side that held none when it was answered about adds none.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn records_answered_about(
        &mut self,
        account: AccountId,
        answers: &HashSet<AnswerId>,
    ) -> Result<HashMap<AnswerId, HashSet<SourceRecordId>>, StoreError> {
        let mut about: HashMap<AnswerId, HashSet<SourceRecordId>> = HashMap::new();
        if answers.is_empty() {
            return Ok(about);
        }
        let answers: Vec<String> = answers.iter().map(ToString::to_string).collect();
        let rows = sqlx::query(
            "SELECT answer_id, source_id FROM kept_apart_records WHERE account_id = ? \
             AND source_id IS NOT NULL AND answer_id IN (SELECT value FROM json_each(?))",
        )
        .bind(account.to_string())
        .bind(serde_json::to_string(&answers).map_err(StoreError::backend)?)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        for row in &rows {
            let its = about.entry(parsed(row, "answer_id")?).or_default();
            its.insert(parsed(row, "source_id")?);
        }
        Ok(about)
    }

    /// Remembers that `transaction` began as a hold if `merged`, about to be merged into it,
    /// did.
    ///
    /// # Errors
    ///
    /// `NotFound` if `transaction` does not exist. Otherwise backend failures.
    pub async fn take_on_hold(
        &mut self,
        transaction: TransactionId,
        merged: TransactionId,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE transactions SET began_as_hold = MAX(began_as_hold, \
             (SELECT began_as_hold FROM transactions WHERE id = ?2)) WHERE id = ?1",
        )
        .bind(transaction.to_string())
        .bind(merged.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// Forgets that `transaction` began as a hold unless it still is one: the record it
    /// began as may be the one just un-merged from it.
    ///
    /// # Errors
    ///
    /// `NotFound` if it does not exist. Otherwise backend failures.
    pub async fn forget_hold(&mut self, transaction: TransactionId) -> Result<(), StoreError> {
        let result = sqlx::query("UPDATE transactions SET began_as_hold = pending WHERE id = ?")
            .bind(transaction.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }

    /// Forgets every answer of `account`, for a test that compares with never having had any.
    ///
    /// # Errors
    ///
    /// Backend failures.
    #[cfg(feature = "testkit")]
    pub async fn forget_answers(&mut self, account: AccountId) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM kept_apart_records WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// The day of the latest record of each connection that still reports `account`: a
    /// removed one isn't there.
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
