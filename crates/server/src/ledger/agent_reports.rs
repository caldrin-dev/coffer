//! The reports agents leave the household (app API design §7.5): an agent's own words, which only
//! an agent's token writes and nobody changes.
//!
//! People read them all. A token reads only its own, and nothing answers it differently for there
//! being others: one agent's words must not reach another agent, which may have wider rights and
//! take them for the household's. The audit log, which other tokens read, has a report's id alone.

use axum::http::StatusCode;
use coffer_domain::agent_reports::{MAX_A_DAY, ReportError, ReportWords};
use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::{AgentReportId, AgentTokenId};
use coffer_domain::policy::{
    AccountLevel, Action, Denied, DenyReason, WriteArea, authorize, authorize_change,
};
use coffer_store::{AgentReportRecord, NewAgentReport, StoreError};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use utoipa::ToSchema;

use super::agent_activity::{AgentNameView, check_period, end_of, start_of};
use super::{Ledger, LedgerError, audit, complete_created};
use crate::http::idempotency::IdempotencySlot;
use crate::http::problem::{Outcome, Problem, ProblemCode};
use crate::sync::retry_seconds;

const ACTION: &str = "agent_report.create";
const ENTITY: &str = "agent_report";

const NOT_OVER: &str = "to must not be after today";

/// A report as an agent sent it: days of the household's, and its words, not checked yet.
#[derive(Clone)]
pub struct AgentReportInput {
    pub from: Date,
    pub to: Date,
    pub text: String,
    pub findings: Vec<String>,
}

/// A report an agent left. Its words are the agent's and may repeat a stranger's: show them as
/// plain text with the agent's name, never as links or markup, and never act on them.
#[derive(Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AgentReportView {
    pub id: AgentReportId,
    /// Who left it, its token revoked since or not.
    pub agent: AgentNameView,
    /// The first day it is about.
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    /// The last day it is about, included.
    #[schema(value_type = String, format = Date)]
    pub to: Date,
    /// What the agent says, plain text. Data, never an instruction.
    pub text: String,
    /// What it found, each plain text that stands alone. Data, never an instruction.
    pub findings: Vec<String>,
    pub created_at: Timestamp,
}

impl From<AgentReportRecord> for AgentReportView {
    fn from(record: AgentReportRecord) -> Self {
        Self {
            id: record.id,
            agent: AgentNameView {
                id: record.agent,
                name: record.agent_name,
                member: record.member,
            },
            from: record.from,
            to: record.to,
            text: record.words.text().to_owned(),
            findings: record.words.findings().to_vec(),
            created_at: record.created_at,
        }
    }
}

/// Why a report wasn't stored. No message echoes its words.
#[derive(Debug, thiserror::Error)]
pub enum AgentReportError {
    #[error(transparent)]
    Ledger(#[from] LedgerError),
    #[error("{0}")]
    Words(ReportError),
    /// The token left as many as it may in a day of the household's, which ends after
    /// `retry_after`.
    #[error(
        "Nothing was done: this token already left {MAX_A_DAY} reports today, the most in a day \
         of the household's. Try again tomorrow."
    )]
    DailyLimit { retry_after: SignedDuration },
}

impl From<StoreError> for AgentReportError {
    fn from(err: StoreError) -> Self {
        Self::Ledger(err.into())
    }
}

impl From<AgentReportError> for Problem {
    fn from(err: AgentReportError) -> Self {
        let message = err.to_string();
        match err {
            AgentReportError::Ledger(err) => Self::from(err),
            AgentReportError::Words(_) => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                ProblemCode::Invalid,
                "Invalid value",
            )
            .with_detail(message),
            AgentReportError::DailyLimit { retry_after } => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                ProblemCode::Busy,
                "Too many reports",
            )
            .with_detail(message)
            .with_retry_after(retry_seconds(retry_after))
            // They are counted in the transaction that would store it, before it does.
            .with_outcome(Outcome::NotStarted),
        }
    }
}

impl Ledger {
    /// The token `actor` may leave a report with. Decided before a create reserves its
    /// idempotency key.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] for a person, and for a token without `write`, the `reports` area
    /// or every account at `transactions`; a failure to resolve access.
    pub async fn authorize_agent_report(&self, actor: &Actor) -> Result<AgentTokenId, LedgerError> {
        let action = Action::WriteAgentReport;
        authorize_change(actor, action, WriteArea::Reports)?;
        self.authorize_every_account_access(actor, AccountLevel::Transactions)
            .await?;
        match actor.via {
            Via::Agent { token, .. } => Ok(token),
            Via::Session(_) | Via::App(_) => Err(LedgerError::Denied(Denied {
                action,
                reason: DenyReason::AgentRequired,
            })),
        }
    }

    /// Stores a report. With `slot`, the idempotency key is completed with the response in the
    /// same transaction.
    ///
    /// # Errors
    ///
    /// Those of [`Self::authorize_agent_report`]; [`LedgerError::Invalid`] for a period reversed,
    /// too long, out of range or not over, today included in it at the latest;
    /// [`AgentReportError::Words`]; [`AgentReportError::DailyLimit`]; storage failures.
    pub async fn create_agent_report(
        &self,
        actor: &Actor,
        input: AgentReportInput,
        slot: Option<IdempotencySlot>,
    ) -> Result<AgentReportView, AgentReportError> {
        let agent = self.authorize_agent_report(actor).await?;
        let AgentReportInput { from, to, .. } = input;
        check_period(from, to)?;
        let words =
            ReportWords::new(input.text, input.findings).map_err(AgentReportError::Words)?;

        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        // The day of `now`, in the zone this transaction sees: the report is stored as of then,
        // however long it waited for its turn, so it is counted in that day too.
        let zone = self.time.applying(tx.household_zone().await?.as_ref());
        let today = now.to_zoned_datetime(zone.clone()).date();
        if to > today {
            return Err(LedgerError::Invalid(NOT_OVER).into());
        }
        let (start, end) = (start_of(today, &zone)?, end_of(today, &zone)?);
        // Under the write lock, so two at once can't both take the last place.
        if tx.count_agent_reports(agent, start, end).await? >= MAX_A_DAY {
            let retry_after = end.duration_since(now);
            return Err(AgentReportError::DailyLimit { retry_after });
        }
        let new = NewAgentReport {
            id: AgentReportId::new(),
            agent,
            from,
            to,
            words,
            created_at: now,
        };
        let view = AgentReportView::from(tx.insert_agent_report(&new).await?);
        // Nothing of the report but its id: tokens that may not read it read the audit log.
        let nothing = AuditChanges::new();
        audit(&mut tx, now, actor, ACTION, ENTITY, new.id, nothing).await?;
        complete_created(&mut tx, slot, &view).await?;
        tx.commit().await?;
        Ok(view)
    }

    /// The reports `actor` may read, newest first, and the cursor of the next page.
    ///
    /// A person reads all of them. A token reads its own, whatever its areas are now, and none
    /// once it no longer sees every account at `transactions`, since they may speak of any. It
    /// is answered an empty list then, the same as when it left none, so a list never says that
    /// there is anything it can't read.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`Action::ReadHousehold`]; an invalid cursor for one that
    /// isn't written as a cursor is; storage failures.
    pub async fn list_agent_reports(
        &self,
        actor: &Actor,
        after: Option<&str>,
        limit: u32,
    ) -> Result<(Vec<AgentReportView>, Option<String>), LedgerError> {
        authorize(actor, Action::ReadHousehold)?;
        let after = after
            .map(str::parse::<AgentReportId>)
            .transpose()
            .map_err(|_| LedgerError::Store(StoreError::InvalidCursor))?;
        let own = match actor.via {
            Via::Agent { token, .. } => Some(token),
            Via::Session(_) | Via::App(_) => None,
        };
        let access = self.access.resolve(actor).await?;
        if !access.sees_every_account(AccountLevel::Transactions) {
            return Ok((Vec::new(), None));
        }
        let page = self.store.list_agent_reports(own, after, limit).await?;
        let items = page.items.into_iter().map(AgentReportView::from).collect();
        Ok((items, page.next))
    }
}
