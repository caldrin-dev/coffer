//! Changing a planned item within a transaction somebody opened: the one way its plan changes,
//! whether a patch asks for it or what is said of its bills (bill matching design §6).

use std::collections::BTreeSet;

use coffer_domain::identity::Actor;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::{
    CalendarMonth, EffectiveFrom, PlanItemType, PlanSchedule, PlanSchedules, PlanValues,
};
use coffer_store::{BillItemSaid, BillPauseAct, PlannedItemRecord, SettlementRecord, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;

use super::patch::{CheckedPatch, NewSchedule, Planned};
use super::{ENTITY, invalid_month, pauses};
use crate::bills::whose::{About, Speaker};
use crate::bills::{PlanBefore, bill_days};
use crate::ledger::bill_names::listed_at_the_earliest;
use crate::ledger::settlements::{end_outdated, settlements_value};
use crate::ledger::{LedgerError, audit};

/// An item once it was changed.
pub(in crate::ledger) struct Changed {
    /// As its values and schedule are this month.
    pub(in crate::ledger) record: PlannedItemRecord,
    /// The settlements it still has.
    pub(in crate::ledger) settlements: Vec<SettlementRecord>,
    /// Those that the change ended.
    pub(in crate::ledger) ended: Vec<SettlementRecord>,
    /// Whether anything was written.
    pub(in crate::ledger) is_new: bool,
}

/// Changes item `id` as `patch` says, with its audit entry, on `today`, the household's day. A patch
/// that changes nothing writes nothing.
///
/// # Errors
///
/// [`LedgerError::NotFound`] for an unknown item; [`LedgerError::Invalid`] for a value the item may
/// not hold; [`LedgerError::BillConflict`] when an agent would change what a member said, that the
/// item ended included; [`LedgerError::Conflict`] and [`LedgerError::PartsBill`] when it doesn't fit
/// what was linked or settled; storage failures.
pub(in crate::ledger) async fn change_in(
    tx: &mut StoreTx,
    actor: &Actor,
    (now, today): (Timestamp, Date),
    id: PlannedItemId,
    patch: CheckedPatch,
) -> Result<Changed, LedgerError> {
    let this_month = CalendarMonth::of(today).map_err(invalid_month)?;
    let current = tx.get_planned_item(id, this_month).await?;
    let Planned {
        changes,
        versions,
        schedule,
        mut audited,
    } = patch.changes(tx, &current, today).await?;
    let settlements = tx.settlements_of_item(id).await?;
    if audited.is_empty() {
        return Ok(Changed {
            record: current,
            settlements,
            ended: Vec::new(),
            is_new: false,
        });
    }
    let speaker = Speaker::of(actor);
    if schedule.is_some() {
        keep_the_end(tx, speaker, id).await?;
    }
    // A new name, note, hint or tier changes no bill, and needs none of them read.
    let changes_a_bill = |(month, new): &(CalendarMonth, PlanValues)| {
        let says = |values: &PlanValues| {
            let kind = (values.direction, values.spending);
            (values.amount, values.category, kind)
        };
        says(new) != says(&current.values_in(*month))
    };
    let changes_bills = schedule.is_some()
        || changes.schedule.is_some()
        || changes.active.is_some()
        || versions.iter().any(changes_a_bill);
    let before = if changes_bills {
        Some(PlanBefore::read(tx, now, id, (today, this_month)).await?)
    } else {
        None
    };
    if let Some(active) = changes.active {
        let act = BillPauseAct {
            by: speaker.said_by(),
            at: now,
        };
        audited = pauses::record(tx, id, (this_month, act), active, audited).await?;
    }
    if speaker.is_member() {
        // What the bills cost is this member's word from then on.
        let says_cost = |(month, new): &(CalendarMonth, PlanValues)| {
            let cost = |values: &PlanValues| (values.amount, values.direction, values.spending);
            (cost(new) != cost(&current.values_in(*month))).then_some(month.first_day())
        };
        let since = versions.iter().filter_map(says_cost).min();
        // A one-off has one bill, whatever month it was in.
        let is_one_off = current.schedule.item_type() == PlanItemType::OneOff;
        let is_every = changes.schedule.is_some() || (is_one_off && since.is_some());
        let every = is_every.then_some(Date::ZERO);
        if let Some(from) = every.or(since) {
            tx.end_lowered_bills(id, from..=Date::MAX, now).await?;
        }
    }
    let new_days = schedule.as_ref();
    let spoken_of = new_days.map(|new| SpokenOf::by(&current.schedules, new));
    tx.update_planned_item(id, changes, now).await?;
    if let Some(new) = schedule {
        let from = EffectiveFrom::Month(new.asked);
        tx.add_plan_schedule(id, today, from, new.schedule, new.of_budget)
            .await?;
    }
    for (month, values) in versions {
        if month > this_month.next() {
            tx.add_waiting_plan_version(id, today, month, values)
                .await?;
        } else {
            tx.add_plan_version(id, today, EffectiveFrom::Month(month), values)
                .await?;
        }
    }
    if let Some(before) = before {
        audited = before.keep(tx, now, speaker, audited).await?;
    }
    let record = tx.get_planned_item(id, this_month).await?;
    if let Some(spoken_of) = spoken_of.filter(|_| speaker.is_member()) {
        end_lines_of(tx, [&current, &record], &spoken_of, (now, today)).await?;
    }
    // A settlement was made on what its month then owed and when, so a change to either ends
    // it. It errs toward counting, and the member can settle again.
    let (settlements, ended) =
        end_outdated(tx, speaker, settlements, this_month, &current, &record).await?;
    if !ended.is_empty() {
        audited = audited.unset("settlements", settlements_value(&ended)?);
    }
    let action = "planned_item.update";
    audit(tx, now, actor, action, ENTITY, id, audited).await?;
    Ok(Changed {
        record,
        settlements,
        ended,
        is_new: true,
    })
}

/// Which bills a member speaks of who gives an item a schedule.
enum SpokenOf {
    /// Those from this day on.
    From(Date),
    /// Only the end is another, whatever else waited: those that it takes away or gives back. One that
    /// was no bill any more is over if it was due from this day on.
    End(Option<Date>),
}

impl SpokenOf {
    /// By `new`, given to an item that `had` these schedules.
    fn by(had: &PlanSchedules, new: &NewSchedule) -> Self {
        let held = had.in_force(new.asked);
        if !new.schedule.has_dates_of(&held) {
            return Self::From(new.asked.first_day());
        }
        let ends = [held, new.schedule].into_iter();
        let ends = ends.filter_map(|one| match one {
            PlanSchedule::Recurring { end_on, .. } => end_on,
            _ => None,
        });
        Self::End(ends.min().and_then(|end| end.tomorrow().ok()))
    }

    /// Whether the bill of `on` is one, which `was` on that day before the change and `is` on this
    /// one since.
    fn has(&self, on: Date, was: Option<Date>, is: Option<Date>) -> bool {
        match self {
            Self::From(first) => is.or(was).unwrap_or(on) >= *first,
            Self::End(over_from) if was.is_none() && is.is_none() => {
                over_from.is_some_and(|first| on >= first)
            }
            Self::End(_) => was.is_some() != is.is_some(),
        }
    }
}

/// Ends at `now` what is listed as left owed for less by agents of the bills that a member speaks of
/// who left the item, which `was` so, as it `is`. Each is told by its place in its month, whatever day
/// it had when an agent did that.
async fn end_lines_of(
    tx: &mut StoreTx,
    [was, is]: [&PlannedItemRecord; 2],
    spoken_of: &SpokenOf,
    (now, today): (Timestamp, Date),
) -> Result<(), LedgerError> {
    let since = listed_at_the_earliest(today)?;
    for (seq, entry) in tx.lowered_bills_of(&BTreeSet::from([is.id]), since).await? {
        let on = entry.bill.on;
        let month = CalendarMonth::of(on).map_err(invalid_month)?;
        let place = usize::try_from(entry.place).ok();
        let day = |item| bill_days(item, month, today).get(place?).copied();
        if spoken_of.has(on, day(was), day(is)) {
            tx.end_lowered_bill(seq, now).await?;
        }
    }
    Ok(())
}

/// Takes `item` up again as a patch asks for it, in a transaction that a test opened.
///
/// # Errors
///
/// Those of [`change_in`].
#[cfg(feature = "testkit")]
pub(crate) async fn take_up_for_tests(
    tx: &mut StoreTx,
    actor: &Actor,
    (now, today): (Timestamp, Date),
    item: PlannedItemId,
) -> Result<(), LedgerError> {
    let patch = super::PlannedItemPatch {
        active: Some(true),
        ..super::PlannedItemPatch::default()
    };
    let patch = CheckedPatch::new(patch)?;
    change_in(tx, actor, (now, today), item, patch).await?;
    Ok(())
}

/// Refuses an agent another schedule while the one there is says what a member said: that the item
/// ended.
async fn keep_the_end(
    tx: &mut StoreTx,
    speaker: Speaker,
    id: PlannedItemId,
) -> Result<(), LedgerError> {
    for one in tx.bill_item_answers(id).await? {
        let BillItemSaid::Ended {
            schedule_changed: false,
            ..
        } = one.said
        else {
            continue;
        };
        speaker.stand_above(one.by, About::from(&one))?;
    }
    Ok(())
}
