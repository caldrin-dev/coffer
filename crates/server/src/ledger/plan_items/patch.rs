//! A patch to a planned item: its values checked before the write lock is taken, then
//! against the item it would leave, giving what changes and its audit record.

use coffer_domain::audit::AuditChanges;
use coffer_domain::forecast::goal_draws;
use coffer_domain::ids::{AccountId, CategoryId};
use coffer_domain::money::Money;
use coffer_domain::plan::{
    CalendarMonth, EffectiveFrom, GoalSpending, PlanDirection, PlanError, PlanItemType,
    PlanSchedule, PlanSpending, PlanTier, PlanValues, PlanVersions, PlannedItemName,
    ReplacedSchedules, ScheduleChange, resolved_tier, validate_amount,
};
use coffer_domain::transactions::Notes;
use coffer_store::{PlannedItemChanges, PlannedItemRecord, StoreTx};
use jiff::civil::Date;

use super::{
    GOAL_LINKED_CURRENCY, NO_MONTH, PlannedItemPatch, TYPE_CHANGED, check_category, check_hint,
    invalid, resolved_spending, schedule_text,
};
use crate::http::problem::ProblemCode;
use crate::ledger::LedgerError;
use crate::ledger::covers::cover_inputs;
use crate::ledger::transactions::{Patch, notes};

const GOAL_SPENT: &str = "This goal was already spent. Make a new goal for the next round, and \
     leave this one as it is.";

/// `audited` with what differs between the amounts `from` and `to`.
fn amount_audited(mut audited: AuditChanges, from: Money, to: Money, prefix: &str) -> AuditChanges {
    if to.minor_units != from.minor_units {
        audited = audited.change(
            &format!("{prefix}amount_minor"),
            from.minor_units,
            to.minor_units,
        );
    }
    if to.currency != from.currency {
        audited = audited.change(
            &format!("{prefix}currency"),
            from.currency.as_str(),
            to.currency.as_str(),
        );
    }
    audited
}

/// A patch's text and amount, validated before the write lock is taken.
pub(in crate::ledger) struct CheckedPatch {
    name: Option<PlannedItemName>,
    amount: Option<Money>,
    notes: Patch<Notes>,
    category: Option<CategoryId>,
    direction: Option<PlanDirection>,
    account_hint: Patch<AccountId>,
    active: Option<bool>,
    schedule: Option<PlanSchedule>,
    spending: Option<PlanSpending>,
    tier: Option<PlanTier>,
    effective_from: EffectiveFrom,
    /// Whether its schedule only says when the item ended, or that it goes on.
    pub(super) is_an_end: bool,
}

/// What a patch comes to: the item's own changes, the new version of its values and its new
/// schedule if they change, and what the audit trail says.
pub(in crate::ledger) struct Planned {
    pub(in crate::ledger) changes: PlannedItemChanges,
    /// The versions to write, in order: each with the month it takes effect from and its
    /// values. A change is followed by one for each later month a change is already pending
    /// for, as the later write is the one that reads.
    pub(in crate::ledger) versions: Vec<(CalendarMonth, PlanValues)>,
    /// A recurring item's new schedule. It is one value, so it also replaces another pending.
    pub(in crate::ledger) schedule: Option<NewSchedule>,
    pub(in crate::ledger) audited: AuditChanges,
}

/// A schedule to give a recurring item.
pub(in crate::ledger) struct NewSchedule {
    /// The month it is asked for from.
    pub(in crate::ledger) asked: CalendarMonth,
    pub(in crate::ledger) schedule: PlanSchedule,
    /// Whether the item is a budget then, which goes on as it was until the schedule's first date.
    pub(in crate::ledger) of_budget: bool,
}

impl CheckedPatch {
    pub(in crate::ledger) fn new(patch: PlannedItemPatch) -> Result<Self, LedgerError> {
        let name = patch
            .name
            .as_deref()
            .map(PlannedItemName::parse)
            .transpose()
            .map_err(invalid)?;
        if let Some(amount) = patch.amount {
            validate_amount(amount).map_err(invalid)?;
        }
        // Empty notes clear them.
        let notes = match &patch.notes {
            Patch::Absent => Patch::Absent,
            Patch::Clear => Patch::Clear,
            Patch::Set(value) => notes(value)?.map_or(Patch::Clear, Patch::Set),
        };
        Ok(Self {
            name,
            amount: patch.amount,
            notes,
            category: patch.category,
            direction: patch.direction,
            account_hint: patch.account_hint,
            active: patch.active,
            schedule: patch.schedule,
            spending: patch.spending,
            tier: patch.tier,
            effective_from: patch.effective_from.unwrap_or_default(),
            is_an_end: false,
        })
    }

    /// The same, of an item said to have ended or to go on: a word on the bills from that day on and
    /// on none before.
    pub(in crate::ledger) fn of_an_end(self) -> Self {
        Self {
            is_an_end: true,
            ..self
        }
    }

    /// Checks what this patch changes against the item it would leave, `today` being the
    /// household's day, and returns what differs from `current` (read in `today`'s month) with
    /// its audit record. What it leaves alone isn't checked again: an item whose category
    /// has since been archived can still be renamed.
    pub(in crate::ledger) async fn changes(
        self,
        tx: &mut StoreTx,
        current: &PlannedItemRecord,
        today: Date,
    ) -> Result<Planned, LedgerError> {
        let this_month = CalendarMonth::of(today).map_err(|_| LedgerError::Internal(NO_MONTH))?;
        let item_type = current.schedule.item_type();
        // The values and the schedule are changed from the month `effective_from` names, so they
        // are compared with those in force then. A month that can't be written only matters if
        // they do change.
        let effective = self.effective_from.resolve(today, item_type);
        let asked = effective.as_ref().copied().unwrap_or(this_month);
        let dated = current.schedules.in_force(asked);
        let of_budget = current.versions.in_force(asked).spending == Some(PlanSpending::Budget);
        // A budget goes on as it was until its new schedule's first date, so what is sent with
        // that schedule starts with it.
        let from = match self.schedule {
            Some(schedule) if of_budget && !schedule.has_dates_of(&dated) => {
                schedule.first_month_since(asked)
            }
            _ => asked,
        };
        let replaced = self.schedule.filter(|_| of_budget).and_then(|schedule| {
            current.schedules.replaced_by(&ScheduleChange {
                effective_from: asked,
                starts: from,
                written_on: today,
                schedule,
            })
        });
        let unpatched = Unpatched {
            versions: &current.versions,
            from,
            replaced,
        };
        let base = unpatched.in_force(from);
        let direction = self.direction.unwrap_or(base.direction);
        let category = self.category.unwrap_or(base.category);
        // A schedule sent counts from `asked` on, so even the one in force then says something
        // when another waits: it takes that one back.
        let taken_back =
            self.schedule == Some(dated) && current.schedules.pending_after(asked).is_some();
        let schedule = if taken_back {
            current.schedules.without_waiting(asked)
        } else {
            self.schedule.unwrap_or(dated)
        };
        if schedule.item_type() != item_type {
            return Err(LedgerError::Invalid(TYPE_CHANGED));
        }
        let direction_changed = direction != base.direction;
        if direction_changed || schedule != dated {
            schedule.validate(direction).map_err(invalid)?;
        }
        if direction_changed || category != base.category {
            check_category(tx, category, direction).await?;
        }

        let spending = resolved_spending(
            self.spending,
            base.spending.unwrap_or(PlanSpending::Bill),
            direction,
            &schedule,
        )?;
        let tier = tier_left(self.tier, &base, direction, &schedule, spending)?;
        let amount = self.amount.unwrap_or(base.amount);
        if amount.currency != base.amount.currency {
            check_linked_currency(tx, current, amount).await?;
        }

        if moves_goal_later(&dated, &schedule) && already_spent(tx, current, amount, today).await? {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, GOAL_SPENT));
        }

        let (mut changes, mut audited) = self.own_changes(tx, current).await?;

        let values = PlanValues {
            amount,
            direction,
            category,
            spending,
            tier,
        };
        let mut new_schedule = None;
        let waits_already = from > asked && current.schedules.awaits(&schedule, from);
        if taken_back || (schedule != dated && !waits_already) {
            effective.as_ref().map_err(|&err| invalid(err))?;
            audited = schedule_audited(audited, current, asked, &schedule)?;
            if item_type == PlanItemType::Recurring {
                new_schedule = Some(NewSchedule {
                    asked,
                    schedule,
                    of_budget,
                });
            } else {
                // A one-off and a goal have one schedule for every month.
                changes.schedule = Some(schedule);
            }
        }
        let versions;
        (audited, versions) = self
            .versions_left(tx, &unpatched, values, &schedule, this_month, audited)
            .await?;
        if !versions.is_empty() {
            effective.map_err(invalid)?;
        }
        if new_schedule.is_some() || !versions.is_empty() {
            audited = audited.set("effective_from", from.to_string());
        }
        Ok(Planned {
            changes,
            versions,
            schedule: new_schedule,
            audited,
        })
    }
}

impl CheckedPatch {
    /// The versions that leave the item with `values` from the month they start in, with what
    /// holds until then and what still waits after, and `audited` with what they change.
    async fn versions_left(
        &self,
        tx: &mut StoreTx,
        unpatched: &Unpatched<'_>,
        values: PlanValues,
        schedule: &PlanSchedule,
        this_month: CalendarMonth,
        mut audited: AuditChanges,
    ) -> Result<(AuditChanges, Vec<(CalendarMonth, PlanValues)>), LedgerError> {
        let from = unpatched.from;
        let mut versions = Vec::new();
        let first = unpatched.replaced.map(|one| one.first);
        if let Some(first) = first.filter(|first| *first < from) {
            let pending = *unpatched.versions.in_force(first);
            let kept = unpatched.in_force(first);
            (audited, versions) =
                replacing_waiting(audited, versions, this_month, (first, pending), kept);
        }
        let read = *unpatched.versions.in_force(from);
        if values != versions.last().map_or(read, |(_, written)| *written) {
            if let PlanSchedule::OneOff { on } = *schedule
                && on < this_month.first_day()
            {
                return Err(invalid(PlanError::PastOneOffKeepsValues));
            }
            audited = values_audited(audited, &read, &values, "");
            versions.push((from, values));
        }
        for (later, pending) in pending_after(unpatched.versions, from) {
            let carried = self
                .carried(tx, &unpatched.in_force(later), schedule)
                .await?;
            (audited, versions) =
                replacing_waiting(audited, versions, this_month, (later, pending), carried);
        }
        Ok((audited, versions))
    }

    /// What a patch leaves `pending`, a change already waiting for a later month, with: its values
    /// with the fields the patch names. They are written again even when they are what was pending,
    /// since the patch's own version has a higher sequence and would read for that month too.
    async fn carried(
        &self,
        tx: &mut StoreTx,
        pending: &PlanValues,
        schedule: &PlanSchedule,
    ) -> Result<PlanValues, LedgerError> {
        let direction = self.direction.unwrap_or(pending.direction);
        let category = self.category.unwrap_or(pending.category);
        schedule.validate(direction).map_err(invalid)?;
        if direction != pending.direction || category != pending.category {
            check_category(tx, category, direction).await?;
        }
        let spending = resolved_spending(
            self.spending,
            pending.spending.unwrap_or(PlanSpending::Bill),
            direction,
            schedule,
        )?;
        let tier = tier_left(self.tier, pending, direction, schedule, spending)?;
        Ok(PlanValues {
            amount: self.amount.unwrap_or(pending.amount),
            direction,
            category,
            spending,
            tier,
        })
    }

    /// What the patch changes of the item itself, whatever the month: its name, hint, notes and
    /// whether it is active.
    async fn own_changes(
        &self,
        tx: &mut StoreTx,
        current: &PlannedItemRecord,
    ) -> Result<(PlannedItemChanges, AuditChanges), LedgerError> {
        let mut changes = PlannedItemChanges::default();
        let mut audited = AuditChanges::new();
        if let Some(name) = self.name.clone().filter(|name| *name != current.name) {
            audited = audited.change("name", current.name.as_str(), name.as_str());
            changes.name = Some(name);
        }
        let hint = match self.account_hint {
            Patch::Absent => current.account_hint,
            Patch::Clear => None,
            Patch::Set(account) => Some(account),
        };
        if hint != current.account_hint {
            if let Some(account) = hint {
                check_hint(tx.get_account(account).await)?;
            }
            audited = audited.change("account_hint", current.account_hint, hint);
            changes.account_hint = Some(hint);
        }
        let new_notes = match self.notes.clone() {
            Patch::Absent => current.notes.clone(),
            Patch::Clear => None,
            Patch::Set(notes) => Some(notes),
        };
        if new_notes != current.notes {
            audited = audited.change(
                "notes",
                current.notes.as_ref().map(Notes::as_str),
                new_notes.as_ref().map(Notes::as_str),
            );
            changes.notes = Some(new_notes);
        }
        if let Some(active) = self.active.filter(|active| *active != current.active) {
            audited = audited.change("active", current.active, active);
            changes.active = Some(active);
        }
        Ok((changes, audited))
    }
}

/// An item's values by month before a patch changes any. Those that came with a budget's schedule
/// start when that one does, so when a patch replaces it they move to `from`, the month the new one
/// starts in, or go when the budget goes on as it was. Until then what was in force before holds.
struct Unpatched<'a> {
    versions: &'a PlanVersions,
    from: CalendarMonth,
    replaced: Option<ReplacedSchedules>,
}

impl Unpatched<'_> {
    fn in_force(&self, month: CalendarMonth) -> PlanValues {
        *match self.replaced {
            Some(one) if !one.undone && month >= self.from => {
                self.versions.in_force(month.max(one.last))
            }
            Some(one) if month >= one.first && one.first_began_when_asked => {
                self.versions.at_the_start_of(one.first)
            }
            Some(one) if month >= one.first => self.versions.before(one.first),
            _ => self.versions.in_force(month),
        }
    }
}

/// `audited` with `item`'s schedule changed to `schedule` from `asked`, unless that is the one it
/// has then, and the one waiting for a later month that it drops.
fn schedule_audited(
    audited: AuditChanges,
    item: &PlannedItemRecord,
    asked: CalendarMonth,
    schedule: &PlanSchedule,
) -> Result<AuditChanges, LedgerError> {
    let before = schedule_text(&item.schedules.in_force(asked))?;
    let after = schedule_text(schedule)?;
    let audited = if after == before {
        audited
    } else {
        audited.change("schedule", before, after.clone())
    };
    let Some(dropped) = item.schedules.pending_after(asked) else {
        return Ok(audited);
    };
    Ok(audited.change("next_month_schedule", schedule_text(&dropped)?, after))
}

/// `versions` and `audited` with what the change `waiting` for a later month becomes, unless that
/// month reads `carried` already. A value sent counts from its month on, so it replaces the one
/// that waits even when it is the one already in force.
fn replacing_waiting(
    audited: AuditChanges,
    mut versions: Vec<(CalendarMonth, PlanValues)>,
    this_month: CalendarMonth,
    (later, pending): (CalendarMonth, PlanValues),
    carried: PlanValues,
) -> (AuditChanges, Vec<(CalendarMonth, PlanValues)>) {
    // A version just written has the higher sequence, so it reads there too.
    let reads = versions.last().map_or(pending, |(_, written)| *written);
    if carried == reads {
        return (audited, versions);
    }
    versions.push((later, carried));
    let audited = carried_audited(audited, this_month, later, &pending, &carried);
    (audited, versions)
}

/// `audited` with what a change waiting for `later` becomes, under names that say the month.
fn carried_audited(
    audited: AuditChanges,
    this_month: CalendarMonth,
    later: CalendarMonth,
    pending: &PlanValues,
    carried: &PlanValues,
) -> AuditChanges {
    let prefix = if later == this_month.next() {
        "next_month_".to_owned()
    } else {
        format!("{later}_")
    };
    values_audited(audited, pending, carried, &prefix)
        .set(&format!("{prefix}effective_from"), later.to_string())
}

/// The changes in `versions` that wait for a month after `from`, soonest first.
fn pending_after(versions: &PlanVersions, from: CalendarMonth) -> Vec<(CalendarMonth, PlanValues)> {
    let timeline = versions.timeline();
    let waiting = timeline.iter().filter_map(|one| {
        let starts = one.span.from.filter(|starts| *starts > from)?;
        Some((starts, one.version.values))
    });
    waiting.collect()
}

/// Refuses `amount`'s currency when something linked to `item` is in another. A link promises the
/// goal's currency is the transaction's in the month it posted. Earlier months keep theirs, so a
/// change is safe when it is to the one every link is in.
async fn check_linked_currency(
    tx: &mut StoreTx,
    item: &PlannedItemRecord,
    amount: Money,
) -> Result<(), LedgerError> {
    let linked = tx.goal_link_currencies(item.id).await?;
    if linked.iter().any(|linked| *linked != amount.currency) {
        return Err(LedgerError::Conflict(
            ProblemCode::Conflict,
            GOAL_LINKED_CURRENCY,
        ));
    }
    Ok(())
}

/// Whether `to` gives a goal a later start or a later due date than `from`.
fn moves_goal_later(from: &PlanSchedule, to: &PlanSchedule) -> bool {
    match (from, to) {
        (
            PlanSchedule::Goal {
                start_on: old_start,
                due_on: old_due,
                ..
            },
            PlanSchedule::Goal {
                start_on, due_on, ..
            },
        ) => start_on > old_start || due_on > old_due,
        _ => false,
    }
}

/// Whether the goal `current`, which a patch leaves with `amount`, was already used (spec §8.9
/// R8a): what is spent on it reaches its amount, the lower of the old and the new, or it is
/// completed and anything counts on it, a cover's draw included. Only its own currency counts.
async fn already_spent(
    tx: &mut StoreTx,
    current: &PlannedItemRecord,
    amount: Money,
    today: Date,
) -> Result<bool, LedgerError> {
    let month = CalendarMonth::of(today).map_err(|_| LedgerError::Internal(NO_MONTH))?;
    let completed = matches!(
        current.schedule,
        PlanSchedule::Goal {
            completed: true,
            ..
        }
    );
    let used = tx.goals_used(today).await?;
    let covers = cover_inputs(&used.covers);
    Ok([current.amount, amount].into_iter().any(|target| {
        let linked = used
            .spent
            .iter()
            .filter(|one| one.goal == current.id)
            .map(|one| one.spent);
        let spent = GoalSpending::sorted(target.currency, linked).counted_minor;
        let drawn = !goal_draws(&covers, current.id, target.currency, month).is_empty();
        spent >= target.minor_units || (completed && (spent > 0 || drawn))
    }))
}

/// `audited` with what differs between the values `from` and `to`, each field's name led
/// by `prefix`.
fn values_audited(
    mut audited: AuditChanges,
    from: &PlanValues,
    to: &PlanValues,
    prefix: &str,
) -> AuditChanges {
    if to.category != from.category {
        audited = audited.change(&format!("{prefix}category"), from.category, to.category);
    }
    audited = amount_audited(audited, from.amount, to.amount, prefix);
    if to.direction != from.direction {
        audited = audited.change(
            &format!("{prefix}direction"),
            from.direction.as_str(),
            to.direction.as_str(),
        );
    }
    if to.spending != from.spending {
        audited = audited.change(
            &format!("{prefix}spending"),
            from.spending.map(PlanSpending::as_str),
            to.spending.map(PlanSpending::as_str),
        );
    }
    if to.tier != from.tier {
        audited = audited.change(
            &format!("{prefix}tier"),
            from.tier.map(PlanTier::as_str),
            to.tier.map(PlanTier::as_str),
        );
    }
    audited
}

/// The tier an item is left with. One staying an outflow keeps its tier unless one is sent;
/// one becoming an outflow takes its kind's default unless one is sent, and one becoming
/// income loses it.
fn tier_left(
    sent: Option<PlanTier>,
    base: &PlanValues,
    direction: PlanDirection,
    schedule: &PlanSchedule,
    spending: Option<PlanSpending>,
) -> Result<Option<PlanTier>, LedgerError> {
    let kept = if direction == base.direction {
        base.tier
    } else {
        None
    };
    resolved_tier(sent.or(kept), direction, schedule, spending).map_err(invalid)
}
