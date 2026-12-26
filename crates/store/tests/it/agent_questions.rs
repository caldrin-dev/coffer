//! Migration 0070 keeps what was there, a question that can't be read hides no other, and the
//! database itself keeps a question and its one answer as they were.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::path::Path;

use coffer_domain::agent_questions::QuestionState;
use coffer_domain::ids::{AgentQuestionId, AgentReportId, AgentTokenId, MemberId};
use coffer_store::Store;
use jiff::civil::date;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;

use crate::plan_tiers::migrations_up_to;

async fn pool_at(path: &Path) -> SqlitePool {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true);
    SqlitePool::connect_with(options).await.unwrap()
}

/// Ada and a token of hers.
async fn ada_and_token(pool: &SqlitePool) -> (String, AgentTokenId) {
    let (ada, token) = (MemberId::new().to_string(), AgentTokenId::new());
    let member = "INSERT INTO members (id, username, display_name, role, created_at) \
                  VALUES (?, 'ada', 'Ada', 'admin', 0)";
    sqlx::query(member).bind(&ada).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO agent_tokens (id, member_id, name, scope, token_hash, prefix, created_at) \
         VALUES (?, ?, 'old', 'write', randomblob(32), 'coffer_0', 0)",
    )
    .bind(token.to_string())
    .bind(&ada)
    .execute(pool)
    .await
    .unwrap();
    (ada, token)
}

async fn insert(
    pool: &SqlitePool,
    token: AgentTokenId,
    (question, answers, last_day): (&str, &str, &str),
) -> AgentQuestionId {
    let id = AgentQuestionId::new();
    sqlx::query(
        "INSERT INTO agent_questions (id, agent_id, question, answers_json, if_unanswered, \
         last_day, created_at) VALUES (?, ?, ?, ?, 'Nothing', ?, 0)",
    )
    .bind(id.to_string())
    .bind(token.to_string())
    .bind(question)
    .bind(answers)
    .bind(last_day)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn answer(
    pool: &SqlitePool,
    verb: &str,
    question: AgentQuestionId,
    place: i64,
    member: &str,
) -> bool {
    let sql = format!(
        "{verb} INTO agent_question_answers (question_id, place, member_id, answered_at) \
         VALUES (?, ?, ?, 0)"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(question.to_string())
        .bind(place)
        .bind(member)
        .execute(pool)
        .await
        .is_ok()
}

#[tokio::test]
async fn an_upgrade_keeps_the_reports_and_starts_with_no_question() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let pool = pool_at(&path).await;
    migrations_up_to(69).run(&pool).await.unwrap();
    let (_, token) = ada_and_token(&pool).await;
    let report = AgentReportId::new();
    sqlx::query(
        "INSERT INTO agent_reports (id, agent_id, from_day, to_day, words, findings_json, \
         created_at) VALUES (?, ?, '2026-10-01', '2026-10-07', 'fine', '[]', 0)",
    )
    .bind(report.to_string())
    .bind(token.to_string())
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let reports = store.list_agent_reports(None, None, 50).await.unwrap();
    assert_eq!(reports.items.len(), 1);
    let questions = store.list_agent_questions(None, None, None, 50).await;
    assert_eq!(questions.unwrap().items, []);
}

#[tokio::test]
async fn a_question_that_cant_be_read_hides_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let (ada, token) = ada_and_token(&pool).await;
    let yes_or_no = r#"["Yes", "No"]"#;
    let mut ids = Vec::new();
    for row in [
        ("over?", yes_or_no, "2026-10-06"),
        ("open?", yes_or_no, "2026-10-07"),
        ("turned \u{202e}round?", yes_or_no, "2026-10-07"),
        ("no texts?", "[1, 2]", "2026-10-07"),
        ("the same?", r#"["Yes", "yes"]"#, "2026-10-07"),
        ("no day?", yes_or_no, "2026-10-32"),
        ("answered?", yes_or_no, "2026-10-06"),
    ] {
        ids.push(insert(&pool, token, row).await);
    }
    assert!(answer(&pool, "INSERT", ids[6], 1, &ada).await);
    pool.close().await;

    let today = date(2026, 10, 7);
    let in_state = |state| Some((state, today));
    for limit in [1, 2, 7] {
        for (state, expected) in [
            (None, vec![ids[6], ids[1], ids[0]]),
            (in_state(QuestionState::Open), vec![ids[1]]),
            (in_state(QuestionState::Answered), vec![ids[6]]),
            (in_state(QuestionState::Expired), vec![ids[0]]),
        ] {
            let (mut read, mut after) = (Vec::new(), None);
            loop {
                let page = store.list_agent_questions(Some(token), state, after, limit);
                let page = page.await.unwrap();
                read.extend(page.items.iter().map(|question| question.id));
                let Some(next) = page.next else { break };
                after = Some(next.parse().unwrap());
            }
            assert_eq!(read, expected, "{state:?} in pages of {limit}");
        }
    }
}

/// The app asks for the open ones at each opening, and questions are never deleted. The open ones
/// here are the oldest, so a walk from the newest would read every question there is.
#[tokio::test]
async fn the_open_ones_are_found_without_reading_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let (_, token) = ada_and_token(&pool).await;
    sqlx::query(
        "WITH RECURSIVE n (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM n WHERE n < 20000) \
         INSERT INTO agent_questions (id, agent_id, question, answers_json, if_unanswered, \
         last_day, created_at) \
         SELECT printf('01900000-0000-7000-8000-%012x', n), ?, 'open?', '[\"Yes\", \"No\"]', \
         'Nothing', iif(n <= 3, '2026-10-07', '2026-10-06'), 0 FROM n",
    )
    .bind(token.to_string())
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let open = Some((QuestionState::Open, date(2026, 10, 7)));
    // The newest of all, which leaves the three; the newest open one, which leaves two; the oldest.
    let id = |n: u32| -> AgentQuestionId {
        let id = format!("01900000-0000-7000-8000-{n:012x}");
        id.parse().unwrap()
    };
    for (agent, by_day) in [
        (None, "agent_questions_last_day (last_day>?)"),
        (
            Some(token),
            "agent_questions_open (agent_id=? AND last_day>?)",
        ),
    ] {
        for (after, left) in [
            (None, vec![id(3), id(2), id(1)]),
            (Some(id(20_000)), vec![id(3), id(2), id(1)]),
            (Some(id(3)), vec![id(2), id(1)]),
            (Some(id(1)), vec![]),
        ] {
            let plan = store.explain_agent_questions_for_tests(agent, open, after);
            let plan = plan.await.unwrap();
            let search = format!("SEARCH agent_questions USING INDEX {by_day}");
            let own = agent.is_some();
            assert!(plan.contains(&search), "own {own}: {plan:#?}");
            assert!(!plan.iter().any(|step| step.starts_with("SCAN")), "{own}");
            let page = store.list_agent_questions(agent, open, after, 50).await;
            let read = page.unwrap().items.into_iter().map(|question| question.id);
            assert!(read.eq(left), "own {own}, after {after:?}");
        }
    }
}

/// Nobody would read an answer to a revoked token's question. One answered before stays so.
#[tokio::test]
async fn an_unanswered_question_of_a_revoked_token_is_expired() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let (ada, token) = ada_and_token(&pool).await;
    let row = |last_day| ("open?", r#"["Yes", "No"]"#, last_day);
    let answered = insert(&pool, token, row("2026-10-07")).await;
    let over = insert(&pool, token, row("2026-10-06")).await;
    let waiting = insert(&pool, token, row("2026-10-07")).await;
    assert!(answer(&pool, "INSERT", answered, 1, &ada).await);

    let today = date(2026, 10, 7);
    for (case, revoked_at, open, expired) in [
        ("live", None, vec![waiting], vec![over]),
        ("revoked", Some(1), vec![], vec![waiting, over]),
    ] {
        sqlx::query("UPDATE agent_tokens SET revoked_at = ?")
            .bind(revoked_at)
            .execute(&pool)
            .await
            .unwrap();
        let mut tx = store.begin().await.unwrap();
        let counted = tx.count_open_agent_questions(token, today).await.unwrap();
        drop(tx);
        assert_eq!(counted, open.len() as u64, "{case}: counted");
        for (state, expected) in [
            (QuestionState::Open, open),
            (QuestionState::Answered, vec![answered]),
            (QuestionState::Expired, expired),
        ] {
            for agent in [None, Some(token)] {
                let page = store.list_agent_questions(agent, Some((state, today)), None, 50);
                let items = page.await.unwrap().items;
                let read: Vec<_> = items.iter().map(|question| question.id).collect();
                let own = agent.is_some();
                assert_eq!(read, expected, "{case}, {state:?}, own {own}");
            }
        }
    }
    pool.close().await;
}

/// Days are compared as text, so one written otherwise would be open and over at once.
#[tokio::test]
async fn a_last_day_is_written_as_days_are() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let _store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let (_, token) = ada_and_token(&pool).await;
    let asked = async |day: &str| {
        sqlx::query(
            "INSERT INTO agent_questions (id, agent_id, question, answers_json, if_unanswered, \
             last_day, created_at) VALUES (?, ?, 'open?', '[\"Yes\", \"No\"]', 'Nothing', ?, 0)",
        )
        .bind(AgentQuestionId::new().to_string())
        .bind(token.to_string())
        .bind(day)
        .execute(&pool)
        .await
        .is_ok()
    };
    assert!(asked("2027-01-01").await);
    for day in ["20270101", "2027-1-1", "2027-01-01T00:00:00", "", "soon"] {
        assert!(!asked(day).await, "{day:?}");
    }
}

#[tokio::test]
async fn the_database_keeps_a_question_and_its_first_answer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coffer.db");
    let store = Store::open(&path).await.unwrap();
    let pool = pool_at(&path).await;
    let (ada, token) = ada_and_token(&pool).await;
    let row = ("open?", r#"["Yes", "No"]"#, "2026-10-07");
    let id = insert(&pool, token, row).await;
    assert!(!answer(&pool, "INSERT", id, 2, &ada).await, "no such place");
    assert!(answer(&pool, "INSERT", id, 1, &ada).await);
    for verb in ["INSERT", "INSERT OR REPLACE"] {
        assert!(!answer(&pool, verb, id, 0, &ada).await, "{verb}");
    }
    for change in [
        // Its answers the other way round, under the answer given.
        "INSERT OR REPLACE INTO agent_questions (id, agent_id, question, answers_json, \
         if_unanswered, last_day, created_at) SELECT id, agent_id, question, '[\"No\", \"Yes\"]', \
         if_unanswered, last_day, created_at FROM agent_questions",
        "UPDATE agent_questions SET question = 'other?'",
        "DELETE FROM agent_questions",
        "UPDATE agent_question_answers SET place = 0",
        "DELETE FROM agent_question_answers",
    ] {
        assert!(
            sqlx::query(change).execute(&pool).await.is_err(),
            "{change}"
        );
    }
    pool.close().await;
    let kept = store.list_agent_questions(None, None, None, 1).await;
    let kept = kept.unwrap().items.remove(0);
    assert_eq!(kept.answer.unwrap().place, 1);
}
