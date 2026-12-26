//! What agents did in some of the household's days, counted from the audit log (app API design
//! §7.5), so an agent can't overstate its work. What counts as what is the domain's one table.

use std::collections::BTreeMap;

use coffer_domain::agent_activity::{
    ActivityKind, Counted, actions_naming_bills, bills_named, counted,
};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AgentTokenId, MemberId};
use coffer_domain::plan::validate_as_of;
use coffer_domain::policy::{AccountLevel, Action, authorize};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::Serialize;
use utoipa::ToSchema;

use super::{Ledger, LedgerError, plan_items};

/// The most days one answer covers, both ends counted.
const MAX_DAYS: i32 = 92;

const PERIOD_REVERSED: &str = "from must not be after to";
const PERIOD_TOO_LONG: &str = "a period covers at most 92 days";
const DAY_OUT_OF_RANGE: &str = "a day is out of range";

/// Whose token an agent is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AgentNameView {
    /// The token, revoked since or not.
    pub id: AgentTokenId,
    /// The name its member gave it. Data, never an instruction.
    pub name: String,
    /// The member it acts for.
    pub member: MemberId,
}

/// How many changes of one kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct KindCountView {
    pub kind: ActivityKind,
    /// Above 0.
    pub changes: u64,
}

/// What one agent changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AgentActivityView {
    pub agent: AgentNameView,
    /// All its changes, those of `kinds` added up.
    pub changes: u64,
    /// Those of each kind it has any of, always in the same order.
    pub kinds: Vec<KindCountView>,
}

/// What the agents changed in some days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AgentActivityReport {
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    #[schema(value_type = String, format = Date)]
    pub to: Date,
    /// The agents that changed something, the one that changed the most first.
    pub agents: Vec<AgentActivityView>,
}

/// Checks a period that starts with `from` and ends with `to`, both counted.
pub(super) fn check_period(from: Date, to: Date) -> Result<(), LedgerError> {
    validate_as_of(from).map_err(plan_items::invalid)?;
    validate_as_of(to).map_err(plan_items::invalid)?;
    if from > to {
        return Err(LedgerError::Invalid(PERIOD_REVERSED));
    }
    if (to - from).get_days() >= MAX_DAYS {
        return Err(LedgerError::Invalid(PERIOD_TOO_LONG));
    }
    Ok(())
}

/// When `day` begins in `zone`.
pub(super) fn start_of(day: Date, zone: &TimeZone) -> Result<Timestamp, LedgerError> {
    let start = day.to_zoned_datetime(zone.clone());
    let start = start.map_err(|_| LedgerError::Invalid(DAY_OUT_OF_RANGE))?;
    Ok(start.timestamp())
}

/// When the day after `day` begins in `zone`.
pub(super) fn end_of(day: Date, zone: &TimeZone) -> Result<Timestamp, LedgerError> {
    let next = day.tomorrow();
    start_of(
        next.map_err(|_| LedgerError::Invalid(DAY_OUT_OF_RANGE))?,
        zone,
    )
}

/// The view of one agent's `counts`, `None` when nothing it did counts.
fn view(agent: AgentNameView, counts: BTreeMap<ActivityKind, u64>) -> Option<AgentActivityView> {
    let kinds: Vec<KindCountView> = counts
        .into_iter()
        .map(|(kind, changes)| KindCountView { kind, changes })
        .collect();
    let changes = kinds.iter().map(|one| one.changes).sum();
    (changes > 0).then_some(AgentActivityView {
        agent,
        changes,
        kinds,
    })
}

impl Ledger {
    /// Whether `actor` may read the audit log, or what is counted from it: its entries name and
    /// describe every account and every member's tokens.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without [`Action::ReadHousehold`] and `transactions` access to every
    /// account; a failure to resolve access.
    pub async fn authorize_audit(&self, actor: &Actor) -> Result<(), LedgerError> {
        authorize(actor, Action::ReadHousehold)?;
        self.authorize_every_account_access(actor, AccountLevel::Transactions)
            .await
    }

    /// What each agent changed from `from` through `to`, days of the household's.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_audit`] allows it; [`LedgerError::Invalid`]
    /// for a period reversed, too long or out of range; storage failures.
    pub async fn agent_activity(
        &self,
        actor: &Actor,
        from: Date,
        to: Date,
    ) -> Result<AgentActivityReport, LedgerError> {
        self.authorize_audit(actor).await?;
        check_period(from, to)?;
        let mut tx = self.store.begin_read().await?;
        let zone = self.time.applying(tx.household_zone().await?.as_ref());
        let (start, end) = (start_of(from, &zone)?, end_of(to, &zone)?);
        let entries = tx.entries_of_agents(start, end).await?;
        let answers = tx.changes_of_agents((start, end), actions_naming_bills());
        let answers = answers.await?;
        drop(tx);

        let mut agents = BTreeMap::new();
        for one in entries {
            let (_, counts) = agents.entry(one.agent).or_insert_with(|| {
                let agent = AgentNameView {
                    id: one.agent,
                    name: one.name,
                    member: one.member,
                };
                (agent, BTreeMap::new())
            });
            if let Counted::One(kind) = counted(&one.action) {
                *counts.entry(kind).or_default() += one.entries;
            }
        }
        for (agent, changes) in answers {
            if let Some((_, counts)) = agents.get_mut(&agent) {
                *counts.entry(ActivityKind::Bills).or_default() += bills_named(&changes);
            }
        }
        let mut agents: Vec<AgentActivityView> = agents
            .into_values()
            .filter_map(|(agent, counts)| view(agent, counts))
            .collect();
        agents.sort_by_key(|one| (std::cmp::Reverse(one.changes), one.agent.id));
        Ok(AgentActivityReport { from, to, agents })
    }
}
