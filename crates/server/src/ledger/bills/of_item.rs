//! What was said once of all of an item's bills, as a reader is served it: that it ended, and that
//! it is paid where coffer can't see (bill matching design §6).

use std::cmp::Reverse;

use coffer_domain::ids::PlannedItemId;
use coffer_store::{BillItemAnswer, BillItemSaid};
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use super::{BillFilter, IsRecent, cut};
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
}

/// What an agent said of an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ItemByAgent {
    pub item: PlannedItemId,
    pub said: ItemWord,
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    pub said_by: BillSaidBy,
    /// Whether the schedule of an item that `ended` was changed since: only another change of its
    /// `schedule` undoes that.
    pub schedule_changed_since: bool,
}

/// What agents said of items.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct ItemsByAgents {
    /// As many as a page may have bills, the latest said first.
    pub shown: Vec<ItemByAgent>,
    /// How many others there are.
    pub others: usize,
}

impl ItemsByAgents {
    /// Those of `said` that `filter` takes and that an agent said lately.
    pub(super) fn of<'a>(
        said: impl Iterator<Item = &'a BillItemAnswer>,
        filter: &BillFilter,
        is_recent: IsRecent<'_>,
    ) -> Self {
        let of_agents = said
            .filter(|one| filter.is_of(one.item) && one.by.agent.is_some() && is_recent(one.at));
        let mut shown: Vec<ItemByAgent> = of_agents.map(by_agent).collect();
        shown.sort_by_key(|one| Reverse(one.said_by.at));
        Self {
            others: cut(&mut shown, filter.limit()),
            shown,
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
