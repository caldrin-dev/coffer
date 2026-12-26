//! The reports agents leave the household (app API design §7.5). A row is never changed or deleted.

use coffer_domain::agent_reports::ReportWords;
use coffer_domain::ids::{AgentReportId, AgentTokenId, MemberId};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;

use crate::agent_words::AgentWords;
use crate::convert::{parsed, text, time};
use crate::{Page, Store, StoreError, StoreTx};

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

const REPORTS: AgentWords<AgentReportRecord> = AgentWords {
    table: "agent_reports",
    select: "SELECT agent_reports.id, agent_reports.agent_id, agent_tokens.name, \
         agent_tokens.member_id, agent_reports.from_day, agent_reports.to_day, \
         agent_reports.words, agent_reports.findings_json, agent_reports.created_at \
         FROM agent_reports JOIN agent_tokens ON agent_tokens.id = agent_reports.agent_id",
    read: from_row,
};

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
        REPORTS.one(&mut self.tx, new.id.to_string()).await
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
        REPORTS.count(&mut self.tx, agent, from, to).await
    }
}

impl Store {
    /// The reports of `agent`, or everyone's for `None`, newest first, those before `after`. It
    /// is an id that is only compared, and `next` is always one. A report that can't be read is
    /// left out, so a page may hold fewer than `limit` and still have a `next`.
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
        let after = after.map(|id| id.to_string());
        let all = crate::agent_words::Narrow {
            push: |_: &mut sqlx::QueryBuilder<sqlx::Sqlite>| {},
            leaves_few: false,
        };
        REPORTS
            .page::<AgentReportId>(&self.pool, agent, all, after, limit)
            .await
    }
}
