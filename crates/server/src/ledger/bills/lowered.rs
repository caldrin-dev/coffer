//! The bills that agents left owed for less, or closed, beyond what payments paid, as a reader is
//! served them (bill matching design §6): every entry that `crate::bills::stored` wrote as each write
//! was committed and that nothing ended, whatever the other lists of what agents did say.

use std::cmp::Reverse;

use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Money;
use coffer_store::LoweredBill;
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use super::{Asked, cut};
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
    /// Those of `entries` whose items `asked` takes.
    pub(super) fn of(entries: Vec<(i64, LoweredBill)>, asked: &Asked<'_>) -> Self {
        let entries = entries.into_iter().map(|(_, entry)| entry);
        let entries = entries.filter(|entry| asked.is_of(entry.bill.item));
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
            others: cut(&mut shown, asked.filter.limit()),
            shown,
        }
    }
}
