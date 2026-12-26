//! The bills that agents left owed for less, or closed, beyond what payments paid, as a reader is
//! served them (bill matching design §6): the entries that `crate::bills::stored` wrote as each write
//! was committed, but for those that another list of what agents did shows by the very same write.

use std::cmp::Reverse;

use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Money;
use coffer_store::LoweredBill;
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use super::{BillFilter, ClosedByAgent, ItemByAgent, ItemWord, cut};
use crate::bills::stored::StoredBills;
use crate::ledger::bill_names::BillSaidBy;

/// A bill that an agent left owed for less.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LoweredByAgent {
    /// The planned item, which may be deleted since.
    pub item: PlannedItemId,
    /// Its name when the agent did that.
    pub name: String,
    /// The day the bill had before.
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    /// What the bill came to before: what payments paid of it and what was left to pay.
    pub before: Money,
    /// What it came to once the agent had done that. The rest was owed no more, though nobody paid
    /// it.
    pub after: Money,
    /// Who did that.
    pub lowered_by: BillSaidBy,
}

/// The bills that agents left owed for less.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct LoweredByAgents {
    /// As many as a page may have bills, the latest first.
    pub shown: Vec<LoweredByAgent>,
    /// How many others there are. Ask for one `item`, or with a higher `limit`, to see more.
    pub others: usize,
}

impl LoweredByAgents {
    /// Those of `entries` that `filter` takes, but for what `closed` or `said`, all there is on the
    /// other two lists, shows of the same write.
    pub(super) fn of(
        entries: Vec<(i64, LoweredBill)>,
        stored: &StoredBills,
        filter: &BillFilter,
        (closed, said): (&[ClosedByAgent], &[ItemByAgent]),
    ) -> Self {
        let is_shown = |entry: &LoweredBill| {
            let (item, at) = (entry.bill.item, entry.at);
            closed.iter().any(|one| {
                (one.item, one.said_by.at) == (item, at) && stored.is_bill_of(entry, one.due_on)
            }) || said.iter().any(|one| {
                (one.item, one.said_by.at) == (item, at)
                    && (one.said == ItemWord::Paused || one.from <= entry.bill.on)
            })
        };
        let entries = entries.into_iter().map(|(_, entry)| entry);
        let entries = entries.filter(|entry| filter.is_of(entry.bill.item) && !is_shown(entry));
        let shown = entries.map(|entry| LoweredByAgent {
            item: entry.bill.item,
            name: entry.item_name,
            due_on: entry.bill.on,
            before: entry.before,
            after: entry.after,
            lowered_by: BillSaidBy::new(entry.by, entry.at),
        });
        let mut shown: Vec<LoweredByAgent> = shown.collect();
        shown.sort_by_key(|one| Reverse(one.lowered_by.at));
        Self {
            others: cut(&mut shown, filter.limit()),
            shown,
        }
    }
}
