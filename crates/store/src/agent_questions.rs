//! The questions agents ask the household and the one answer each may have (app API design §7.5).
//! No row of either is ever changed or deleted.

use coffer_domain::agent_questions::{QuestionState, QuestionSubject, QuestionWords};
use coffer_domain::ids::{AgentQuestionId, AgentTokenId, MemberId};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row as _, Sqlite};

use crate::agent_words::{AgentWords, Narrow};
use crate::convert::{parsed, parsed_opt, text, time, time_opt};
use crate::{Page, Store, StoreError, StoreTx};

/// A question to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAgentQuestion {
    pub id: AgentQuestionId,
    pub agent: AgentTokenId,
    pub words: QuestionWords,
    /// The household's last day to answer it.
    pub last_day: Date,
    pub about: Option<QuestionSubject>,
    pub created_at: Timestamp,
}

/// The answer a person chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChosenAnswer {
    /// Its place among the question's answers, counted from 0.
    pub place: u8,
    pub member: MemberId,
    pub at: Timestamp,
}

/// A stored question, with who asked it and its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentQuestionRecord {
    pub id: AgentQuestionId,
    pub agent: AgentTokenId,
    /// The name its member gave the token, which none ever changes.
    pub agent_name: String,
    /// Whose token it is.
    pub member: MemberId,
    /// Whether the token was revoked, so that nobody would read an answer.
    pub is_agent_revoked: bool,
    pub words: QuestionWords,
    pub last_day: Date,
    /// What it is about, `None` too once that is gone.
    pub about: Option<QuestionSubject>,
    pub answer: Option<ChosenAnswer>,
    pub created_at: Timestamp,
}

const QUESTIONS: AgentWords<AgentQuestionRecord> = AgentWords {
    table: "agent_questions",
    select: "SELECT agent_questions.id, agent_questions.agent_id, agent_tokens.name, \
         agent_tokens.member_id, agent_tokens.revoked_at, agent_questions.question, agent_questions.answers_json, \
         agent_questions.if_unanswered, agent_questions.last_day, agent_questions.created_at, \
         transactions.id AS about_transaction, planned_items.id AS about_item, \
         chosen.place, chosen.member_id AS answered_by, chosen.answered_at \
         FROM agent_questions JOIN agent_tokens ON agent_tokens.id = agent_questions.agent_id \
         LEFT JOIN transactions ON transactions.id = agent_questions.transaction_id \
         LEFT JOIN planned_items ON planned_items.id = agent_questions.item_id \
         LEFT JOIN agent_question_answers AS chosen ON chosen.question_id = agent_questions.id",
    read: from_row,
};

fn from_row(row: &SqliteRow) -> Result<AgentQuestionRecord, StoreError> {
    let answers = serde_json::from_str(&text(row, "answers_json")?).map_err(|_| {
        // The parser's own message could hold the words.
        StoreError::backend(std::io::Error::other("a question's answers can't be read"))
    })?;
    let words = QuestionWords::new(text(row, "question")?, answers, text(row, "if_unanswered")?);
    let transaction = parsed_opt(row, "about_transaction")?.map(QuestionSubject::Transaction);
    let item = parsed_opt(row, "about_item")?.map(QuestionSubject::PlanItem);
    let place: Option<i64> = row.try_get("place").map_err(StoreError::from_sqlx)?;
    let chosen = (
        place,
        parsed_opt(row, "answered_by")?,
        time_opt(row, "answered_at")?,
    );
    let answer = match chosen {
        (Some(place), Some(member), Some(at)) => Some(ChosenAnswer {
            place: u8::try_from(place).map_err(StoreError::backend)?,
            member,
            at,
        }),
        _ => None,
    };
    Ok(AgentQuestionRecord {
        id: parsed(row, "id")?,
        agent: parsed(row, "agent_id")?,
        agent_name: text(row, "name")?,
        member: parsed(row, "member_id")?,
        is_agent_revoked: time_opt(row, "revoked_at")?.is_some(),
        words: words.map_err(StoreError::backend)?,
        last_day: parsed(row, "last_day")?,
        about: transaction.or(item),
        answer,
        created_at: time(row, "created_at")?,
    })
}

/// Leaves the questions in `state` on the household's day `today`, as [`QuestionState::on`] says.
fn push_state(query: &mut QueryBuilder<Sqlite>, state: QuestionState, today: Date) {
    let today = today.to_string();
    match state {
        QuestionState::Answered => {
            query.push(" AND chosen.question_id IS NOT NULL");
        }
        QuestionState::Open => {
            query
                .push(
                    " AND chosen.question_id IS NULL AND agent_tokens.revoked_at IS NULL \
                     AND agent_questions.last_day >= ",
                )
                .push_bind(today);
        }
        QuestionState::Expired => {
            query
                .push(
                    " AND chosen.question_id IS NULL AND (agent_tokens.revoked_at IS NOT NULL \
                     OR agent_questions.last_day < ",
                )
                .push_bind(today)
                .push(")");
        }
    }
}

/// Leaves those in the state given on its day, or all without one. Few are ever open, among all
/// those there were.
fn narrowed(state: Option<(QuestionState, Date)>) -> Narrow<impl Fn(&mut QueryBuilder<Sqlite>)> {
    Narrow {
        push: move |query: &mut QueryBuilder<Sqlite>| {
            if let Some((state, today)) = state {
                push_state(query, state, today);
            }
        },
        leaves_few: matches!(state, Some((QuestionState::Open, _))),
    }
}

impl StoreTx {
    /// Stores a question and answers it with who asked it.
    ///
    /// # Errors
    ///
    /// Backend failures, including a token that does not exist.
    pub async fn insert_agent_question(
        &mut self,
        new: &NewAgentQuestion,
    ) -> Result<AgentQuestionRecord, StoreError> {
        let answers = serde_json::to_string(new.words.answers()).map_err(StoreError::backend)?;
        let (transaction, item) = match new.about {
            Some(QuestionSubject::Transaction(id)) => (Some(id.to_string()), None),
            Some(QuestionSubject::PlanItem(id)) => (None, Some(id.to_string())),
            None => (None, None),
        };
        sqlx::query(
            "INSERT INTO agent_questions (id, agent_id, question, answers_json, if_unanswered, \
             last_day, transaction_id, item_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(new.id.to_string())
        .bind(new.agent.to_string())
        .bind(new.words.question())
        .bind(answers)
        .bind(new.words.if_unanswered())
        .bind(new.last_day.to_string())
        .bind(transaction)
        .bind(item)
        .bind(new.created_at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        self.get_agent_question(new.id).await
    }

    /// One question, with its answer.
    ///
    /// # Errors
    ///
    /// `NotFound` if there is no such question; backend failures, or one that can't be read.
    pub async fn get_agent_question(
        &mut self,
        id: AgentQuestionId,
    ) -> Result<AgentQuestionRecord, StoreError> {
        QUESTIONS.one(&mut self.tx, id.to_string()).await
    }

    /// How many questions `agent` asked at or after `from` and before `to`, whatever became of
    /// them, those that can't be read included.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn count_agent_questions(
        &mut self,
        agent: AgentTokenId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<u64, StoreError> {
        QUESTIONS.count(&mut self.tx, agent, from, to).await
    }

    /// How many questions of `agent` are open on the household's day `today`, as
    /// [`QuestionState::on`] says, those that can't be read included.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn count_open_agent_questions(
        &mut self,
        agent: AgentTokenId,
        today: Date,
    ) -> Result<u64, StoreError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_questions WHERE agent_id = ? AND last_day >= ? \
             AND NOT EXISTS (SELECT 1 FROM agent_question_answers \
                             WHERE question_id = agent_questions.id) \
             AND EXISTS (SELECT 1 FROM agent_tokens \
                         WHERE id = agent_questions.agent_id AND revoked_at IS NULL)",
        )
        .bind(agent.to_string())
        .bind(today.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        u64::try_from(count).map_err(StoreError::backend)
    }

    /// Stores the answer to a question that has none.
    ///
    /// # Errors
    ///
    /// Backend failures: a question that doesn't exist or is answered, or a place that none of
    /// its answers has.
    pub async fn insert_agent_question_answer(
        &mut self,
        question: AgentQuestionId,
        answer: ChosenAnswer,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO agent_question_answers (question_id, place, member_id, answered_at) \
             VALUES (?, ?, ?, ?)",
        )
        .bind(question.to_string())
        .bind(i64::from(answer.place))
        .bind(answer.member.to_string())
        .bind(answer.at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}

impl Store {
    /// The questions of `agent`, or everyone's for `None`, newest first, those before `after`,
    /// and with `state` only those in it on the day given. `after` is an id that is only compared,
    /// and `next` is always one. A question that can't be read is left out, so a page may hold
    /// fewer than `limit` and still have a `next`.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn list_agent_questions(
        &self,
        agent: Option<AgentTokenId>,
        state: Option<(QuestionState, Date)>,
        after: Option<AgentQuestionId>,
        limit: u32,
    ) -> Result<Page<AgentQuestionRecord>, StoreError> {
        let after = after.map(|id| id.to_string());
        QUESTIONS
            .page::<AgentQuestionId>(&self.pool, agent, narrowed(state), after, limit)
            .await
    }

    /// How `SQLite` reads such a page, step by step.
    ///
    /// # Errors
    ///
    /// Backend failures.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn explain_agent_questions_for_tests(
        &self,
        agent: Option<AgentTokenId>,
        state: Option<(QuestionState, Date)>,
        after: Option<AgentQuestionId>,
    ) -> Result<Vec<String>, StoreError> {
        let after = after.map(|id| id.to_string());
        let start = "EXPLAIN QUERY PLAN ";
        let mut query = QUESTIONS.page_query(start, agent, &narrowed(state), after, 51);
        let rows = query.build().fetch_all(&self.pool).await;
        let rows = rows.map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| text(row, "detail")).collect()
    }
}
