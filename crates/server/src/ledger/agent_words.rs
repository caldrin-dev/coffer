//! What the reports agents leave and the questions they ask have in common (app API design §7.5):
//! who writes them, who reads whose, and how many in a day.
//!
//! People read them all. A token reads only its own, and nothing answers it differently for there
//! being others: one agent's words must not reach another agent, which may have wider rights and
//! take them for the household's. The audit log, which other tokens read, has their ids alone.

use axum::http::StatusCode;
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::AgentTokenId;
use coffer_domain::policy::{
    AccountLevel, Action, Denied, DenyReason, WriteArea, authorize, authorize_change,
};
use coffer_store::{StoreError, StoreTx};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};

use super::agent_activity::{end_of, start_of};
use super::{Ledger, LedgerError};
use crate::household_time::HouseholdTime;
use crate::http::problem::{Outcome, Problem, ProblemCode};
use crate::sync::retry_seconds;

/// Whose words an actor reads.
pub(super) enum Reads {
    Everyones,
    Own(AgentTokenId),
    /// None, not even its own.
    Nothing,
}

/// The household's day a write falls in, and the instant, all of one moment.
pub(super) struct WriteDay {
    pub(super) now: Timestamp,
    pub(super) today: Date,
    pub(super) start: Timestamp,
    pub(super) end: Timestamp,
}

impl WriteDay {
    /// The day as `tx` sees it, once its turn came, however long it waited.
    pub(super) async fn seen_by(
        time: &HouseholdTime,
        tx: &mut StoreTx,
    ) -> Result<Self, LedgerError> {
        let here = time.now_seen_by(tx).await?;
        let (today, zone) = (here.date(), here.time_zone());
        Ok(Self {
            now: here.timestamp(),
            today,
            start: start_of(today, zone)?,
            end: end_of(today, zone)?,
        })
    }

    /// How long until the next day.
    pub(super) fn left(&self) -> SignedDuration {
        self.end.duration_since(self.now)
    }
}

/// The cursor `after`, an id that is only ever compared.
pub(super) fn cursor<Id: std::str::FromStr>(
    after: Option<&str>,
) -> Result<Option<Id>, LedgerError> {
    let after = after.map(str::parse::<Id>).transpose();
    after.map_err(|_| LedgerError::Store(StoreError::InvalidCursor))
}

/// The answer to words that were refused. `message` never echoes them.
pub(super) fn refused_words(message: String) -> Problem {
    Problem::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        ProblemCode::Invalid,
        "Invalid value",
    )
    .with_detail(message)
}

/// The answer to a token that left as many as it may in a day, which ends after `retry_after`.
pub(super) fn day_is_full(title: &str, message: String, retry_after: SignedDuration) -> Problem {
    Problem::new(StatusCode::TOO_MANY_REQUESTS, ProblemCode::Busy, title)
        .with_detail(message)
        .with_retry_after(retry_seconds(retry_after))
        // They are counted in the transaction that would store it, before it does.
        .with_outcome(Outcome::NotStarted)
}

impl Ledger {
    /// The token `actor` may leave a report or ask a question with. Decided before a create
    /// reserves its idempotency key.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] for a person, and for a token without `write`, the `reports` area
    /// or every account at `transactions`; a failure to resolve access.
    pub async fn authorize_agent_words(&self, actor: &Actor) -> Result<AgentTokenId, LedgerError> {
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

    /// Whose words `actor` reads: everyone's for a person. A token reads its own, whatever its
    /// areas are now, and none once it no longer sees every account at `transactions`, since they
    /// may speak of any. It is answered an empty list then, the same as when it left none, so a
    /// list never says that there is anything it can't read.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`Action::ReadHousehold`]; a failure to resolve access.
    pub(super) async fn reads_agent_words(&self, actor: &Actor) -> Result<Reads, LedgerError> {
        authorize(actor, Action::ReadHousehold)?;
        let access = self.access.resolve(actor).await?;
        if !access.sees_every_account(AccountLevel::Transactions) {
            return Ok(Reads::Nothing);
        }
        Ok(match actor.via {
            Via::Agent { token, .. } => Reads::Own(token),
            Via::Session(_) | Via::App(_) => Reads::Everyones,
        })
    }
}
