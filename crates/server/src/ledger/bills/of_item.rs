//! What was said once of all of an item's bills, as a reader is served it: that it ended, and that
//! it is paid where coffer can't see (bill matching design §6).

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::iter;

use coffer_domain::ids::{CategoryId, PlannedItemId};
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanDirection, PlanSchedule, PlanSpending};
use coffer_store::{BillItemAnswer, BillItemSaid, BillPauseAct, PlannedItemRecord};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::Serialize;
use utoipa::ToSchema;

use super::ways::PaidFromView;
use super::{Asked, IsRecent, cut};
use crate::bills::stored::{PausedByAgent, StoredBills};
use crate::ledger::bill_names::BillSaidBy;

/// That an item ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ItemEnded {
    #[schema(value_type = String, format = Date)]
    pub on: Date,
    pub said_by: BillSaidBy,
    /// Whether somebody changed the item's schedule since. That then says when it ends, and
    /// `ended_on` can't take this back.
    pub schedule_changed_since: bool,
}

/// That an item is paid where coffer can't see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ItemPaidOutside {
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    pub said_by: BillSaidBy,
}

/// What can be said once of all bills of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemWord {
    /// It has no bill from that day on. `ended_on: null` of `answerBills` takes it back.
    Ended,
    /// It is paid where coffer can't see. `paid_outside_from: null` of `answerBills` takes it back.
    PaidOutside,
    /// It was paused: no money is held for it until `active: true` of `updatePlannedItem`, and nobody
    /// owes its bills of the whole months between.
    Paused,
    /// Whether it is on autopay: `autopay` says which, and `null` that it isn't known. `how_paid` of
    /// `answerBills` says something else.
    Autopay,
    /// What pays it: `paid_from` says what, and `null` that it isn't known. `how_paid` of
    /// `answerBills` says something else.
    PaidFrom,
}

/// What an agent said of an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ItemByAgent {
    pub item: PlannedItemId,
    pub said: ItemWord,
    /// The first day it holds for. For how a one-off is paid, the date of its bill.
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    pub said_by: BillSaidBy,
    /// Whether the schedule of an item that `ended` was changed since: only another change of its
    /// `schedule` undoes that.
    pub schedule_changed_since: bool,
    /// The day an agent took an item that was `paused` up again, when that skipped bills: `said_by`
    /// is then who did. `null` while it is paused.
    #[schema(value_type = Option<String>, format = Date, required)]
    pub taken_up_on: Option<Date>,
    /// What was said of `autopay`; `null` for anything else, and when it was said not to be known.
    #[schema(required)]
    pub autopay: Option<bool>,
    /// What was said of `paid_from`; `null` for anything else, and when it was said not to be known.
    #[schema(required)]
    pub paid_from: Option<PaidFromView>,
}

/// What agents said of items.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct ItemsByAgents {
    /// As many as a page may have bills, the latest said first.
    pub shown: Vec<ItemByAgent>,
    /// How many others there are. Ask for one `item`, or with a higher `limit`, to see more.
    pub others: usize,
}

impl ItemsByAgents {
    /// What agents said lately of the items of `stored`, their pauses of them, by the days of the
    /// zone, and `ways`, what they said lately of how items are paid, as far as `asked` takes the
    /// items.
    pub(super) fn of(
        stored: &StoredBills,
        ways: Vec<ItemByAgent>,
        asked: &Asked<'_>,
        (is_recent, zone): (IsRecent<'_>, &TimeZone),
    ) -> Self {
        let said = stored.said_of_items();
        let said = said.filter(|one| one.by.agent.is_some() && is_recent(one.at));
        let pauses = stored.items().flat_map(|bills| {
            let pauses = bills.records.pauses.iter();
            pauses.filter_map(move |pause| {
                let pause = PausedByAgent::of(bills, pause, stored.day(), is_recent)?;
                Some(paused_by_agent(bills.item.id, &pause, zone))
            })
        });
        let shown = said.map(by_agent).chain(pauses).chain(ways);
        let mut shown: Vec<ItemByAgent> = shown.filter(|one| asked.is_of(one.item)).collect();
        shown.sort_by_key(|one| Reverse(one.said_by.at));
        Self {
            others: cut(&mut shown, asked.filter.limit()),
            shown,
        }
    }
}

/// What a month asks of an item: its amount, what kind of item it is, and its category.
type Terms = (Money, PlanDirection, Option<PlanSpending>, CategoryId);

/// What taking back that an item ended would do to its schedule.
#[derive(Serialize)]
enum TakenBack {
    /// Nobody said that it ended, so there is nothing to take back.
    Nothing,
    /// It had no end before, and goes on without one.
    GoesOn,
    /// It had this end before.
    EndsOn(Date),
}

impl TakenBack {
    fn of(said: &[BillItemAnswer]) -> Self {
        let ended = said.iter().find_map(|one| match one.said {
            BillItemSaid::Ended { had_end_on, .. } => {
                Some(had_end_on.map_or(Self::GoesOn, Self::EndsOn))
            }
            BillItemSaid::PaidOutside => None,
        });
        ended.unwrap_or(Self::Nothing)
    }
}

/// The plan of an item as its revision covers it, as somebody who says something of its bills goes
/// by it: what it asks from this month on, each change that waits included, the schedule there is,
/// the one that waits, and the end that taking back "it ended" would give it. A new name, note or
/// tier changes none of it.
#[derive(Serialize)]
pub(super) struct PlanAsRead {
    terms: Vec<(Option<CalendarMonth>, Terms)>,
    schedule: PlanSchedule,
    waiting: Option<PlanSchedule>,
    taken_back: TakenBack,
}

impl PlanAsRead {
    /// As `item` is in `month`, this one.
    pub(super) fn of(
        item: &PlannedItemRecord,
        said: &[BillItemAnswer],
        month: CalendarMonth,
    ) -> Self {
        let terms = |month| {
            let values = item.values_in(month);
            (
                values.amount,
                values.direction,
                values.spending,
                values.category,
            )
        };
        let rows = item.versions.rows().iter();
        let later = rows
            .map(|row| row.effective_from)
            .filter(|from| *from > month);
        let later: BTreeSet<CalendarMonth> = later.collect();
        let later = later.into_iter().map(|from| (Some(from), terms(from)));
        Self {
            terms: iter::once((None, terms(month))).chain(later).collect(),
            schedule: item.schedule,
            waiting: item.schedules.pending_after(month),
            taken_back: TakenBack::of(said),
        }
    }
}

fn by_agent(one: &BillItemAnswer) -> ItemByAgent {
    let (said, schedule_changed_since) = match one.said {
        BillItemSaid::PaidOutside => (ItemWord::PaidOutside, false),
        BillItemSaid::Ended {
            schedule_changed, ..
        } => (ItemWord::Ended, schedule_changed),
    };
    ItemByAgent {
        item: one.item,
        said,
        from: one.from,
        said_by: BillSaidBy::new(one.by, one.at),
        schedule_changed_since,
        taken_up_on: None,
        autopay: None,
        paid_from: None,
    }
}

fn paused_by_agent(item: PlannedItemId, pause: &PausedByAgent, zone: &TimeZone) -> ItemByAgent {
    let day = |act: BillPauseAct| act.at.to_zoned_datetime(zone.clone()).date();
    let last = pause.last();
    ItemByAgent {
        item,
        said: ItemWord::Paused,
        from: day(pause.paused),
        said_by: BillSaidBy::new(last.by, last.at),
        schedule_changed_since: false,
        taken_up_on: pause.taken_up.map(day),
        autopay: None,
        paid_from: None,
    }
}

/// That one item ended and that it is paid outside, whichever of the two was said of it.
pub(super) fn said_of_item(
    said: &[BillItemAnswer],
) -> (Option<ItemEnded>, Option<ItemPaidOutside>) {
    let (mut ended, mut paid_outside) = (None, None);
    for one in said {
        let (from, said_by) = (one.from, BillSaidBy::new(one.by, one.at));
        match one.said {
            BillItemSaid::PaidOutside => paid_outside = Some(ItemPaidOutside { from, said_by }),
            BillItemSaid::Ended {
                schedule_changed, ..
            } => {
                ended = Some(ItemEnded {
                    on: from,
                    said_by,
                    schedule_changed_since: schedule_changed,
                });
            }
        }
    }
    (ended, paid_outside)
}
