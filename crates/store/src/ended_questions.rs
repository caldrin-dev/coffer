//! The questions that a merge ended and nobody answered (spec §8.4), by what each side held just
//! before it: an un-merge asks them again. Where that is now is worked out when they are read.

use std::collections::{BTreeMap, HashSet};

use coffer_domain::ids::{EndedQuestionId, SourceRecordId, TransactionId};

use crate::convert::{int, parsed, parsed_opt};
use crate::{StoreError, StoreTx, TransactionRecord};

/// `WHERE true` as in [`StoreTx::ask_by_hand`]. What a person entered of one that holds a bank's
/// record since is a row of its own.
const NOTE_OTHER_SIDES: &str = "INSERT INTO questions_merges_ended (question_id, side, transaction_id, source_id) \
    SELECT ended.value ->> 0, 2, t.id, s.id FROM json_each(?1) ended \
    CROSS JOIN transactions t ON t.id = ended.value ->> 1 \
    LEFT JOIN transaction_sources s ON s.transaction_id = t.id \
    UNION ALL SELECT ended.value ->> 0, 2, e.transaction_id, NULL FROM json_each(?1) ended \
    CROSS JOIN entered_by_hand e ON e.transaction_id = ended.value ->> 1";

/// CROSS JOIN reads the few about the bound transactions, never all there are.
const ABOUT: &str = "WITH about AS (SELECT q.question_id FROM json_each(?1) one \
        CROSS JOIN transaction_sources s ON s.transaction_id = one.value \
        CROSS JOIN questions_merges_ended q ON q.source_id = s.id \
    UNION SELECT q.question_id FROM json_each(?1) one \
        CROSS JOIN questions_merges_ended q ON q.transaction_id = one.value \
        WHERE q.source_id IS NULL) \
    SELECT q.question_id, q.side, q.source_id, CASE WHEN q.source_id IS NULL \
        THEN q.transaction_id ELSE COALESCE(s.transaction_id, s.left_transaction_id) END AS place \
    FROM about CROSS JOIN questions_merges_ended q ON q.question_id = about.question_id \
    LEFT JOIN transaction_sources s ON s.id = q.source_id";

/// One side of a question as it was, by what is still known of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndedSide {
    records: HashSet<SourceRecordId>,
    /// The transactions of which it was about what a person entered.
    entered: HashSet<TransactionId>,
    /// The transactions its records are in now, or left, and those a person entered.
    pub places: HashSet<TransactionId>,
}

impl EndedSide {
    /// Whether it was about `record` of `transaction` or, without one, what was entered of it.
    #[must_use]
    pub fn was_about(&self, transaction: TransactionId, record: Option<SourceRecordId>) -> bool {
        self.entered.contains(&transaction)
            || record.is_some_and(|record| self.records.contains(&record))
    }
}

/// A question that a merge ended and nobody answered: whether its two sides are one purchase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedQuestion {
    pub id: EndedQuestionId,
    pub sides: [EndedSide; 2],
}

impl EndedQuestion {
    /// Whether the two hold the very records that they held when it was open.
    #[must_use]
    pub fn is_as_it_was(&self, one: &TransactionRecord, other: &TransactionRecord) -> bool {
        let holds = |side: &EndedSide, of: &TransactionRecord| {
            side.records == of.sources.iter().map(|its| its.id).collect()
        };
        let [a, b] = &self.sides;
        (holds(a, one) && holds(b, other)) || (holds(a, other) && holds(b, one))
    }

    /// Whether all that it was about is in these two now, each side in one of them: an answer
    /// about the two answers it.
    fn is_between(&self, one: TransactionId, other: TransactionId) -> bool {
        let [a, b] = self.sides.each_ref().map(|side| &side.places);
        let only = |places: &HashSet<_>, id| places.len() == 1 && places.contains(&id);
        (only(a, one) && only(b, other)) || (only(a, other) && only(b, one))
    }
}

impl StoreTx {
    /// Remembers the questions that a merge just ended: each about `one`, a transaction as it was
    /// before the merge, and one of the `others` beside it, which it left as they were. Of `gone`,
    /// the one merged away, only the records can be taken out again.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn note_ended_questions(
        &mut self,
        ended: &[(&TransactionRecord, Vec<TransactionId>)],
        gone: TransactionId,
    ) -> Result<(), StoreError> {
        let mut questions = Vec::new();
        let mut own = Vec::new();
        for (one, others) in ended {
            let mut held: Vec<_> = one.sources.iter().map(|its| Some(its.id)).collect();
            if one.id != gone && (one.entered_by_hand || held.is_empty()) {
                held.push(None);
            }
            if held.is_empty() {
                continue;
            }
            for other in others {
                let id = EndedQuestionId::new().to_string();
                let rows = held.iter().map(|record| {
                    let record = record.map(|record| record.to_string());
                    (id.clone(), one.id.to_string(), record)
                });
                own.extend(rows);
                questions.push((id, other.to_string()));
            }
        }
        if questions.is_empty() {
            return Ok(());
        }
        let statements = [
            (
                "INSERT INTO questions_merges_ended (question_id, side, transaction_id, source_id) \
                 SELECT value ->> 0, 1, value ->> 1, value ->> 2 FROM json_each(?)",
                serde_json::to_string(&own),
            ),
            (NOTE_OTHER_SIDES, serde_json::to_string(&questions)),
        ];
        for (statement, rows) in statements {
            sqlx::query(statement)
                .bind(rows.map_err(StoreError::backend)?)
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// The questions that merges ended about anything that one of `transactions` holds now.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn ended_questions(
        &mut self,
        transactions: &[TransactionId],
    ) -> Result<Vec<EndedQuestion>, StoreError> {
        let rows = sqlx::query(ABOUT)
            .bind(serde_json::to_string(transactions).map_err(StoreError::backend)?)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        let mut questions: BTreeMap<EndedQuestionId, [EndedSide; 2]> = BTreeMap::new();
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
            .map(|(id, sides)| EndedQuestion { id, sides })
            .collect())
    }

    /// Forgets the questions about each of `pairs`: someone just said that the two are two.
    pub(crate) async fn answer_ended_questions(
        &mut self,
        pairs: &[(TransactionId, TransactionId)],
    ) -> Result<(), StoreError> {
        let ones: Vec<TransactionId> = pairs.iter().map(|(one, _)| *one).collect();
        let mut answered = self.ended_questions(&ones).await?;
        answered.retain(|question| {
            let mut pairs = pairs.iter();
            pairs.any(|(one, other)| question.is_between(*one, *other))
        });
        let answered: Vec<EndedQuestionId> = answered.iter().map(|one| one.id).collect();
        self.forget_ended_questions(&answered).await
    }

    /// Forgets `questions`, which are asked again or answered.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn forget_ended_questions(
        &mut self,
        questions: &[EndedQuestionId],
    ) -> Result<(), StoreError> {
        if questions.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = questions.iter().map(ToString::to_string).collect();
        sqlx::query(
            "DELETE FROM questions_merges_ended \
             WHERE question_id IN (SELECT value FROM json_each(?))",
        )
        .bind(serde_json::to_string(&ids).map_err(StoreError::backend)?)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
