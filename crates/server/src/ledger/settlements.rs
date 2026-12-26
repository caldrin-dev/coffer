//! Settling a planned item for one month (spec §8.9 R3, R9a): the occurrences of a recurring
//! bill or a one-off in that month were paid some way the forecast can't see, or won't
//! happen. It never changes the item, and the forecast and the report read it.
//!
//! The same rules as any other plan write: `all` at `write`, decided before anything is
//! looked up, so a token without it can't tell a hidden item from a missing one. A write
//! that says what the month already says writes nothing.
//!
//! Settling says something of each bill of the month, so whose word stands is decided as for any
//! answer (`crate::bills::whose`): an agent settles no month against a member's, and a member's
//! takes the place of all that agents said of the month.

use std::collections::BTreeMap;

use coffer_domain::audit::{AuditChanges, AuditValue};
use coffer_domain::bills::BillSaid;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{AgentTokenId, MemberId, PlannedItemId};
use coffer_domain::plan::{
    CalendarMonth, MAX_ITEM_SETTLEMENTS, PlanTerms, SettlementAfter, SettlementKind,
    occurrences_in, settlement_after, validate_as_of, validate_settlement_month,
};
use coffer_store::{BillAnswerRecord, PlannedItemRecord, SettlementRecord, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::plan_items::invalid;
use super::{Ledger, LedgerError, audit};
use crate::bills::whose::{About, Speaker};
use crate::http::problem::ProblemCode;

const ENTITY: &str = "planned_item";
const NOT_SETTLEABLE: &str = "only a recurring bill or a one-off outflow can be settled";
const NO_OCCURRENCE: &str = "the item has no occurrence in that month";
const TOO_MANY: &str = "an item holds at most 60 settlements";
const SETTLED: &str = "the item is settled for this month: delete that settlement first";
const LIST_TEXT_FAILED: &str = "settlement list serialization failed";

/// One month a planned item is settled for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SettlementView {
    pub month: CalendarMonth,
    pub kind: SettlementKind,
    /// Who settled it.
    pub member: MemberId,
    /// The agent token the member acted through; `null` when signed in.
    #[schema(required)]
    pub agent: Option<AgentTokenId>,
    pub settled_at: Timestamp,
}

impl SettlementView {
    pub(super) fn new(record: &SettlementRecord) -> Self {
        Self {
            month: record.month,
            kind: record.kind,
            member: record.member,
            agent: record.agent,
            settled_at: record.settled_at,
        }
    }
}

/// How a month is settled.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SettlementInput {
    /// `paid` for money gone some way the forecast can't see, `skipped` for money that
    /// won't go. The forecast treats them alike.
    pub kind: SettlementKind,
}

/// The months settled of each item, and how.
pub(super) type Settled = BTreeMap<PlannedItemId, BTreeMap<CalendarMonth, SettlementKind>>;

/// `settlements` by item and month.
pub(super) fn settled_months(settlements: &[SettlementRecord]) -> Settled {
    let mut found = Settled::new();
    for one in settlements {
        found
            .entry(one.item)
            .or_default()
            .insert(one.month, one.kind);
    }
    found
}

/// What `item` is and when it is due, by month.
pub(super) fn terms(item: &PlannedItemRecord) -> PlanTerms<'_> {
    PlanTerms {
        schedules: &item.schedules,
        versions: &item.versions,
    }
}

/// Removes those of `settlements` that no longer say what their month owes now that `speaker` took
/// the item from `before` to `after`, as [`settlement_after`] decides. Returns what is left and what
/// went. The answers given about each bill stay either way, and go with their bill to the day it has
/// now: a change of plan never changes what was said to be paid (bill matching design §7).
///
/// # Errors
///
/// [`LedgerError::BillConflict`] when an agent's change would end what a member settled;
/// [`LedgerError::Conflict`] when this month is settled and would hold what can't be; storage
/// failures.
pub(super) async fn end_outdated(
    tx: &mut StoreTx,
    speaker: Speaker,
    settlements: Vec<SettlementRecord>,
    this_month: CalendarMonth,
    before: &PlannedItemRecord,
    after: &PlannedItemRecord,
) -> Result<(Vec<SettlementRecord>, Vec<SettlementRecord>), LedgerError> {
    let (mut kept, mut ended) = (Vec::new(), Vec::new());
    for one in settlements {
        let becomes = settlement_after(one.month, this_month, terms(before), terms(after));
        // One of a month that was a budget's said nothing, so nobody's word goes with it.
        let was_a_word = terms(before).may_settle(one.month, this_month);
        if was_a_word && becomes != SettlementAfter::Stands {
            speaker.stand_above(one.by(), About::Month(one.month))?;
        }
        match becomes {
            SettlementAfter::Stands => kept.push(one),
            SettlementAfter::Ends => {
                tx.end_settlement(one.item, one.month).await?;
                ended.push(one);
            }
            SettlementAfter::Refuses => {
                return Err(LedgerError::Conflict(ProblemCode::Conflict, SETTLED));
            }
        }
    }
    Ok((kept, ended))
}

/// `settlements` as an audited value: their JSON array of month and kind.
pub(super) fn settlements_value(
    settlements: &[SettlementRecord],
) -> Result<AuditValue, LedgerError> {
    let pairs: Vec<(CalendarMonth, SettlementKind)> = settlements
        .iter()
        .map(|one| (one.month, one.kind))
        .collect();
    serde_json::to_string(&pairs)
        .map(AuditValue::Text)
        .map_err(|_| LedgerError::Internal(LIST_TEXT_FAILED))
}

/// Whether settling the bills of `dates` as `kind` would say nothing new of them: each has the
/// answer it gives, or one that settling never gives and so leaves.
fn say_settled(answers: &[BillAnswerRecord], dates: &[Date], kind: SettlementKind) -> bool {
    dates.iter().all(|on| {
        let mut answers = answers.iter().map(|one| one.answer);
        let said = answers.find(|one| one.bill.on == *on).map(|one| one.said);
        said == Some(kind.into())
            || matches!(said, Some(BillSaid::StillOwed | BillSaid::PaidInFull))
    })
}

/// Takes back what agents said of the month's bills, some of `answers`, for a member who speaks for
/// all of it. Records that in `changes`.
async fn give_way(
    tx: &mut StoreTx,
    (item, month): (PlannedItemId, CalendarMonth),
    answers: &[BillAnswerRecord],
    changes: AuditChanges,
) -> Result<AuditChanges, LedgerError> {
    let agents = answers.iter().filter(|one| one.by.agent.is_some());
    let agents = agents.map(|one| format!("{} {}", one.answer.said.as_str(), one.answer.bill.on));
    let agents: Vec<String> = agents.collect();
    if agents.is_empty() {
        return Ok(changes);
    }
    tx.take_back_agents_answers(item, month).await?;
    Ok(changes.unset("bill_answers", agents.join(",")))
}

impl Ledger {
    /// Settles item `id` for `month`. Saying what the month already says writes nothing and
    /// answers with what is there, who and when included, unless a member says themselves what an
    /// agent said: it is then theirs. What agents answered of the month's bills gives way to a
    /// member's settlement, whatever it says. What a member said is still owed, or was all of it,
    /// stays.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it, whether or
    /// not the item exists; [`LedgerError::Invalid`] for a month outside the plan's years or
    /// too far from today, an item that can't be settled, or a month holding no occurrence
    /// of it; [`LedgerError::NotFound`] for an unknown item; [`LedgerError::Conflict`] when
    /// the item already holds [`MAX_ITEM_SETTLEMENTS`]; [`LedgerError::BillConflict`] for an agent
    /// when a member settled the month another way or answered for a bill of it; storage failures.
    pub async fn settle_planned_item(
        &self,
        actor: &Actor,
        id: PlannedItemId,
        month: CalendarMonth,
        kind: SettlementKind,
    ) -> Result<SettlementView, LedgerError> {
        self.authorize_plan_write(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        validate_settlement_month(month, today).map_err(invalid)?;
        let this_month = CalendarMonth::of(today).map_err(|_| LedgerError::NotFound)?;
        let item = tx.get_planned_item(id, this_month).await?;
        // What the item is in the month settled, which a pending change may make something else.
        if !terms(&item).may_settle(month, this_month) {
            return Err(LedgerError::Invalid(NOT_SETTLEABLE));
        }
        if occurrences_in(&item.schedules.in_force(month), month).is_empty() {
            return Err(LedgerError::Invalid(NO_OCCURRENCE));
        }
        // Inside the write lock, so concurrent writes can't pass the limit.
        let settlements = tx.settlements_of_item(id).await?;
        let current = settlements.iter().find(|one| one.month == month);
        let speaker = Speaker::of(actor);
        let on = item.schedules.occurrences_in(month);
        let answers = tx.bill_answers_in(id, month).await?;
        // A member speaks of every bill the item had in the month, those whose day is gone too, so
        // what is listed of them as left owed for less by agents ends.
        let days = month.first_day()..=month.first_day().last_of_month();
        let ends_a_line = speaker.is_member() && tx.end_lowered_bills(id, days, now).await?;
        let is_new_word = ends_a_line
            || answers.iter().any(|one| speaker.takes_over(one.by))
            || current.is_some_and(|one| speaker.takes_over(one.by()));
        // An answer it gave may have been taken back, or replaced, since.
        if let Some(same) = current
            && same.kind == kind
            && !is_new_word
            && say_settled(&answers, &on, kind)
        {
            return Ok(SettlementView::new(same));
        }
        if let Some(current) = current {
            speaker.stand_above(current.by(), About::Month(month))?;
        }
        for one in &answers {
            if on.contains(&one.answer.bill.on) {
                speaker.stand_above(one.by, About::Bill(one.answer.bill.on))?;
            }
        }
        let month_text = month.to_string();
        let mut audited = match current {
            Some(other) => AuditChanges::new()
                .change("month", month_text.as_str(), month_text.as_str())
                .change("kind", other.kind.as_str(), kind.as_str()),
            None if settlements.len() >= MAX_ITEM_SETTLEMENTS => {
                return Err(LedgerError::Conflict(ProblemCode::Conflict, TOO_MANY));
            }
            None => AuditChanges::new()
                .set("month", month_text)
                .set("kind", kind.as_str()),
        };
        if speaker.is_member() {
            audited = give_way(&mut tx, (id, month), &answers, audited).await?;
        }
        let record = SettlementRecord {
            item: id,
            month,
            kind,
            member: actor.member,
            agent: actor.agent(),
            settled_at: now,
        };
        tx.put_settlement(&record).await?;
        let action = "planned_item.settle";
        audit(&mut tx, now, actor, action, ENTITY, id, audited).await?;
        tx.commit().await?;
        Ok(SettlementView::new(&record))
    }

    /// Removes item `id`'s settlement for `month`, whose occurrences then count again. A
    /// month with none answers the same and writes nothing. It may be any month of the
    /// plan's years, so one that has aged out of the window can still make room. With a member's
    /// goes what agents said of the month's bills since, so that no agent's word is left where a
    /// member's was.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it, whether or
    /// not the item exists; [`LedgerError::Invalid`] for a month outside the plan's years;
    /// [`LedgerError::NotFound`] for an unknown item; [`LedgerError::BillConflict`] for an agent
    /// when a member settled the month themselves; storage failures.
    pub async fn unsettle_planned_item(
        &self,
        actor: &Actor,
        id: PlannedItemId,
        month: CalendarMonth,
    ) -> Result<(), LedgerError> {
        self.authorize_plan_write(actor).await?;
        validate_as_of(month.first_day()).map_err(invalid)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        tx.get_planned_item(
            id,
            CalendarMonth::of(today).map_err(|_| LedgerError::NotFound)?,
        )
        .await?;
        let settlements = tx.settlements_of_item(id).await?;
        let Some(current) = settlements.iter().find(|one| one.month == month) else {
            return Ok(());
        };
        // Its answers are by whoever settled the month, and go with it.
        Speaker::of(actor).stand_above(current.by(), About::Month(month))?;
        let mut audited = AuditChanges::new()
            .unset("month", month.to_string())
            .unset("kind", current.kind.as_str());
        if current.agent.is_none() {
            let answers = tx.bill_answers_in(id, month).await?;
            audited = give_way(&mut tx, (id, month), &answers, audited).await?;
        }
        tx.delete_settlement(id, month).await?;
        let action = "planned_item.unsettle";
        audit(&mut tx, now, actor, action, ENTITY, id, audited).await?;
        tx.commit().await?;
        Ok(())
    }
}
