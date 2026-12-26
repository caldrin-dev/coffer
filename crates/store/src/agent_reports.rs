//! The reports agents leave the household (app API design §7.5). A row is never changed or deleted.

use coffer_domain::agent_reports::ReportWords;
use coffer_domain::ids::{AgentReportId, AgentTokenId, MemberId};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Sqlite};

use crate::audit::first_millisecond_from;
use crate::convert::{parsed, text, time};
use crate::{Page, PageRequest, Store, StoreError, StoreTx};

/// A report to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAgentReport {
    pub id: AgentReportId,
    pub agent: AgentTokenId,
    /// The household's days it is about, both included.
    pub from: Date,
    pub to: Date,
    pub words: ReportWords,
    pub created_at: Timestamp,
}

/// A stored report, with who left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentReportRecord {
    pub id: AgentReportId,
    pub agent: AgentTokenId,
    /// The name its member gave the token, which none ever changes.
    pub agent_name: String,
    /// Whose token it is.
    pub member: MemberId,
    pub from: Date,
    pub to: Date,
    pub words: ReportWords,
    pub created_at: Timestamp,
}

const SELECT: &str = "SELECT agent_reports.id, agent_reports.agent_id, agent_tokens.name, \
     agent_tokens.member_id, agent_reports.from_day, agent_reports.to_day, agent_reports.words, \
     agent_reports.findings_json, agent_reports.created_at \
     FROM agent_reports JOIN agent_tokens ON agent_tokens.id = agent_reports.agent_id";

fn from_row(row: &SqliteRow) -> Result<AgentReportRecord, StoreError> {
    let findings =
        serde_json::from_str(&text(row, "findings_json")?).map_err(StoreError::backend)?;
    Ok(AgentReportRecord {
        id: parsed(row, "id")?,
        agent: parsed(row, "agent_id")?,
        agent_name: text(row, "name")?,
        member: parsed(row, "member_id")?,
        from: parsed(row, "from_day")?,
        to: parsed(row, "to_day")?,
        words: ReportWords::new(text(row, "words")?, findings).map_err(StoreError::backend)?,
        created_at: time(row, "created_at")?,
    })
}

impl StoreTx {
    /// Stores a report and answers it with who left it.
    ///
    /// # Errors
    ///
    /// Backend failures, including a token that does not exist.
    pub async fn insert_agent_report(
        &mut self,
        new: &NewAgentReport,
    ) -> Result<AgentReportRecord, StoreError> {
        let findings = serde_json::to_string(new.words.findings()).map_err(StoreError::backend)?;
        sqlx::query(
            "INSERT INTO agent_reports (id, agent_id, from_day, to_day, words, findings_json, \
             created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(new.id.to_string())
        .bind(new.agent.to_string())
        .bind(new.from.to_string())
        .bind(new.to.to_string())
        .bind(new.words.text())
        .bind(findings)
        .bind(new.created_at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let mut stored = QueryBuilder::<Sqlite>::new(SELECT);
        stored
            .push(" WHERE agent_reports.id = ")
            .push_bind(new.id.to_string());
        let row = stored.build().fetch_one(&mut *self.tx).await;
        from_row(&row.map_err(StoreError::from_sqlx)?)
    }

    /// How many reports `agent` left at or after `from` and before `to`, those that can't be read
    /// included.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn count_agent_reports(
        &mut self,
        agent: AgentTokenId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<u64, StoreError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_reports \
             WHERE agent_id = ? AND created_at >= ? AND created_at < ?",
        )
        .bind(agent.to_string())
        .bind(first_millisecond_from(from))
        .bind(first_millisecond_from(to))
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        u64::try_from(count).map_err(StoreError::backend)
    }
}

impl Store {
    /// The reports of `agent`, or everyone's for `None`, newest first by id, those before `after`:
    /// an id that is only compared, so one of no report, or of another agent's, answers alike.
    ///
    /// A row that can't be read is left out and its id logged. It takes its place in the page all
    /// the same, so a page may hold fewer than `limit`, or none, and still have a `next`.
    ///
    /// `next` is always an id that `after` can be: a page ends at its last row that has one, and
    /// only when none of its rows has does it go on to as many again.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn list_agent_reports(
        &self,
        agent: Option<AgentTokenId>,
        after: Option<AgentReportId>,
        limit: u32,
    ) -> Result<Page<AgentReportRecord>, StoreError> {
        let limit = PageRequest { after: None, limit }.effective_limit();
        let mut before = after.map(|id| id.to_string());
        loop {
            // One extra row tells whether another page exists.
            let mut rows = self
                .agent_report_rows(agent, before.as_deref(), i64::from(limit) + 1)
                .await?;
            let more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let mut items = Vec::with_capacity(rows.len());
            let mut last = None;
            for row in &rows {
                let id = text(row, "id")?;
                if let Ok(report) = from_row(row) {
                    items.push(report);
                } else {
                    // The error could hold the words, so only the id is logged.
                    tracing::error!(report = %id, "an agent's report can't be read");
                }
                if id.parse::<AgentReportId>().is_ok() {
                    last = Some(id.clone());
                }
                before = Some(id);
            }
            if !more || last.is_some() {
                let next = last.filter(|_| more);
                return Ok(Page { items, next });
            }
        }
    }

    /// At most `limit` rows of `agent`'s reports, or of everyone's, newest first by id, those
    /// before the id `before`, whatever it is.
    async fn agent_report_rows(
        &self,
        agent: Option<AgentTokenId>,
        before: Option<&str>,
        limit: i64,
    ) -> Result<Vec<SqliteRow>, StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new(SELECT);
        query.push(" WHERE 1 = 1");
        if let Some(agent) = agent {
            query
                .push(" AND agent_reports.agent_id = ")
                .push_bind(agent.to_string());
        }
        if let Some(before) = before {
            query.push(" AND agent_reports.id < ").push_bind(before);
        }
        query
            .push(" ORDER BY agent_reports.id DESC LIMIT ")
            .push_bind(limit);
        let rows = query.build().fetch_all(&self.pool).await;
        rows.map_err(StoreError::from_sqlx)
    }
}
