//! The open questions of two transactions as they were just before a merge or an un-merge of either
//! (spec §8.4), by what each side held then: an un-merge asks each again. Where that is now is
//! worked out when they are read.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use coffer_domain::ids::{NotedQuestionId, SourceRecordId, TransactionId};

use crate::convert::{int, parsed, parsed_opt};
use crate::{StoreError, StoreTx, TransactionRecord};

/// Two transactions, the lower id first.
type Pair = (TransactionId, TransactionId);

fn pair(one: TransactionId, other: TransactionId) -> Pair {
    (one.min(other), one.max(other))
}

/// What a person entered of one that holds a bank's record since is a row of its own.
const NOTE: &str = "INSERT INTO noted_questions (question_id, side, transaction_id, source_id) \
    WITH asked AS ( \
        SELECT value ->> 0 AS question, 1 AS side, value ->> 1 AS one FROM json_each(?1) \
        UNION ALL SELECT value ->> 0, 2, value ->> 2 FROM json_each(?1)) \
    SELECT asked.question, asked.side, CASE WHEN s.id IS NULL THEN t.id END, s.id FROM asked \
        CROSS JOIN transactions t ON t.id = asked.one \
        LEFT JOIN transaction_sources s ON s.transaction_id = t.id \
    UNION SELECT asked.question, asked.side, e.transaction_id, NULL FROM asked \
        CROSS JOIN entered_by_hand e ON e.transaction_id = asked.one";

/// CROSS JOIN reads the few about the bound transactions, never all there are.
const ABOUT: &str = "WITH about AS (SELECT q.question_id FROM json_each(?1) one \
        CROSS JOIN transaction_sources s ON s.transaction_id = one.value \
        CROSS JOIN noted_questions q ON q.source_id = s.id \
    UNION SELECT q.question_id FROM json_each(?1) one \
        CROSS JOIN noted_questions q ON q.transaction_id = one.value) \
    SELECT q.question_id, q.side, q.source_id, \
        COALESCE(q.transaction_id, s.transaction_id, s.left_transaction_id) AS place \
    FROM about CROSS JOIN noted_questions q ON q.question_id = about.question_id \
    LEFT JOIN transaction_sources s ON s.id = q.source_id";

/// One side of a question as it was, by what is still known of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuestionSide {
    records: HashSet<SourceRecordId>,
    /// The transactions of which it was about what a person entered.
    entered: HashSet<TransactionId>,
    /// The transactions its records are in now, or left, and those a person entered.
    places: BTreeSet<TransactionId>,
}

impl QuestionSide {
    /// Whether it was about `record` of `transaction` or, without one, what was entered of it.
    #[must_use]
    pub fn was_about(&self, transaction: TransactionId, record: Option<SourceRecordId>) -> bool {
        match record {
            Some(record) => self.records.contains(&record),
            None => self.entered.contains(&transaction),
        }
    }

    /// Whether it was about all that `one` holds and, if `exactly`, about nothing else.
    fn covers(&self, one: &TransactionRecord, exactly: bool) -> bool {
        let entered = one.entered_by_hand || one.sources.is_empty();
        let mut its = one.sources.iter();
        its.all(|its| self.records.contains(&its.id))
            && (!entered || self.entered.contains(&one.id))
            && (!exactly || self.records.len() == one.sources.len())
    }

    /// The transaction that all of it is in.
    fn place(&self) -> Option<TransactionId> {
        let only = self.places.first().filter(|_| self.places.len() == 1);
        only.copied()
    }
}

/// A question that was open before a merge or an un-merge: whether its two sides are one purchase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotedQuestion {
    pub id: NotedQuestionId,
    pub sides: [QuestionSide; 2],
}

impl NotedQuestion {
    fn either_way(
        &self,
        one: &TransactionRecord,
        other: &TransactionRecord,
        holds: impl Fn(&QuestionSide, &TransactionRecord) -> bool,
    ) -> bool {
        let [a, b] = &self.sides;
        (holds(a, one) && holds(b, other)) || (holds(a, other) && holds(b, one))
    }

    /// Whether the two hold the very records that it is about.
    #[must_use]
    pub fn is_as_it_was(&self, one: &TransactionRecord, other: &TransactionRecord) -> bool {
        self.either_way(one, other, |side, of| side.covers(of, true))
    }

    /// Whether the two hold nothing that it isn't about: once it is open about them, that says all
    /// that this does.
    #[must_use]
    pub fn is_about_all_of(&self, one: &TransactionRecord, other: &TransactionRecord) -> bool {
        self.either_way(one, other, |side, of| side.covers(of, false))
    }

    /// The transactions that it is about now, but for `two`.
    #[must_use]
    pub fn others(&self, two: [TransactionId; 2]) -> BTreeSet<TransactionId> {
        let places = self.sides.iter().flat_map(|side| &side.places).copied();
        places.filter(|one| !two.contains(one)).collect()
    }

    /// The two that it is about now, each side in one of them: an answer about these answers it.
    fn between(&self) -> Option<Pair> {
        let [a, b] = self.sides.each_ref().map(QuestionSide::place);
        a.zip(b).map(|(one, other)| pair(one, other))
    }

    /// Which side is not the one that is in `other`, if one is.
    #[must_use]
    pub fn side_beside(&self, other: TransactionId) -> Option<QuestionSideNumber> {
        let [a, b] = self
            .sides
            .each_ref()
            .map(|side| side.place() == Some(other));
        match (a, b) {
            (false, true) => Some(QuestionSideNumber(1)),
            (true, false) => Some(QuestionSideNumber(2)),
            _ => None,
        }
    }
}

/// One of the two sides of a question, as it is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestionSideNumber(i64);

impl StoreTx {
    /// Writes down each open question about one of `transactions`, which are about to be merged or
    /// taken apart, by what the two hold now. One that is written down already keeps what it was
    /// about then.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn note_open_questions(
        &mut self,
        transactions: &[TransactionId],
    ) -> Result<(), StoreError> {
        let rows = sqlx::query(
            "SELECT transaction_id, candidate_id FROM duplicate_candidates \
                 WHERE transaction_id IN (SELECT value FROM json_each(?1)) \
             UNION SELECT transaction_id, candidate_id FROM duplicate_candidates \
                 WHERE candidate_id IN (SELECT value FROM json_each(?1))",
        )
        .bind(serde_json::to_string(transactions).map_err(StoreError::backend)?)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut open: BTreeSet<Pair> = BTreeSet::new();
        for row in &rows {
            let (one, other) = (parsed(row, "transaction_id")?, parsed(row, "candidate_id")?);
            open.insert(pair(one, other));
        }
        if open.is_empty() {
            return Ok(());
        }
        // One written down before is kept beside it: it says what the question began with.
        let noted = self.noted_questions(transactions).await?;
        if !noted.is_empty() {
            let ids: BTreeSet<TransactionId> = open
                .iter()
                .flat_map(|(one, other)| [*one, *other])
                .collect();
            let ids: Vec<TransactionId> = ids.into_iter().collect();
            let purchases = self.transactions_by_id(&ids).await?;
            for known in &noted {
                let two = known.between().filter(|two| open.contains(two));
                let held = two.and_then(|two| {
                    let (one, other) = (purchases.get(&two.0)?, purchases.get(&two.1)?);
                    known.is_as_it_was(one, other).then_some(two)
                });
                if let Some(two) = held {
                    open.remove(&two);
                }
            }
        }
        self.note_questions(&open).await
    }

    async fn note_questions(&mut self, questions: &BTreeSet<Pair>) -> Result<(), StoreError> {
        if questions.is_empty() {
            return Ok(());
        }
        let questions = questions.iter();
        let questions: Vec<[String; 3]> = questions
            .map(|(one, other)| {
                let id = NotedQuestionId::new();
                [id.to_string(), one.to_string(), other.to_string()]
            })
            .collect();
        sqlx::query(NOTE)
            .bind(serde_json::to_string(&questions).map_err(StoreError::backend)?)
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// The questions written down about anything that one of `transactions` holds now.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn noted_questions(
        &mut self,
        transactions: &[TransactionId],
    ) -> Result<Vec<NotedQuestion>, StoreError> {
        let rows = sqlx::query(ABOUT)
            .bind(serde_json::to_string(transactions).map_err(StoreError::backend)?)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let mut questions: BTreeMap<NotedQuestionId, [QuestionSide; 2]> = BTreeMap::new();
        for row in &rows {
            let sides = questions.entry(parsed(row, "question_id")?).or_default();
            let side = &mut sides[usize::from(int(row, "side")? != 1)];
            let Some(place) = parsed_opt(row, "place")? else {
                continue;
            };
            side.places.insert(place);
            match parsed_opt(row, "source_id")? {
                Some(record) => side.records.insert(record),
                None => side.entered.insert(place),
            };
        }
        let questions = questions.into_iter();
        Ok(questions
            .map(|(id, sides)| NotedQuestion { id, sides })
            .collect())
    }

    /// Someone just answered whether each of `pairs` is one purchase: forgets the questions written
    /// down about the two.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn answer_noted_questions(
        &mut self,
        pairs: &[(TransactionId, TransactionId)],
    ) -> Result<(), StoreError> {
        let ones: Vec<TransactionId> = pairs.iter().map(|(one, _)| *one).collect();
        let about: HashSet<Pair> = pairs.iter().map(|two| pair(two.0, two.1)).collect();
        let mut answered = self.noted_questions(&ones).await?;
        answered.retain(|one| one.between().is_some_and(|two| about.contains(&two)));
        let answered: Vec<NotedQuestionId> = answered.iter().map(|one| one.id).collect();
        self.forget_noted_questions(&answered).await
    }

    /// Forgets `questions`, which are open again or answered.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn forget_noted_questions(
        &mut self,
        questions: &[NotedQuestionId],
    ) -> Result<(), StoreError> {
        if questions.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = questions.iter().map(ToString::to_string).collect();
        sqlx::query(
            "DELETE FROM noted_questions WHERE question_id IN (SELECT value FROM json_each(?))",
        )
        .bind(serde_json::to_string(&ids).map_err(StoreError::backend)?)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// None of `questions` was about what `transaction` holds, on the side beside each.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn narrow_noted_questions(
        &mut self,
        questions: &[(NotedQuestionId, QuestionSideNumber)],
        transaction: TransactionId,
    ) -> Result<(), StoreError> {
        if questions.is_empty() {
            return Ok(());
        }
        let questions = questions.iter();
        let questions: Vec<(String, i64)> = questions
            .map(|(id, side)| (id.to_string(), side.0))
            .collect();
        sqlx::query(
            "DELETE FROM noted_questions WHERE (question_id, side) IN \
                 (SELECT value ->> 0, value ->> 1 FROM json_each(?1)) \
             AND (transaction_id = ?2 OR source_id IN \
                 (SELECT id FROM transaction_sources WHERE transaction_id = ?2))",
        )
        .bind(serde_json::to_string(&questions).map_err(StoreError::backend)?)
        .bind(transaction.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
