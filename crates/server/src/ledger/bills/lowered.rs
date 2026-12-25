//! The bills that agents left owed for less, or closed, beyond what payments paid, as a reader is
//! served them (bill matching design §6). `crate::bills::stored` found them as each write was
//! committed, and wrote them down. Here is which of them still say something that no other list does.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillId, BillSaid, Weight};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Money;
use coffer_domain::plan::CalendarMonth;
use coffer_store::LoweredBill;
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use super::{BillFilter, IsRecent, cut};
use crate::bills::stored::{LetGoBy, Side, StoredBills};
use crate::ledger::bill_names::BillSaidBy;

/// A bill that an agent left owed for less.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LoweredByAgent {
    /// The planned item, which may be deleted since.
    pub item: PlannedItemId,
    /// Its name when the agent did that.
    pub name: String,
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    /// What the bill came to before: what payments paid of it and what was left to pay.
    pub before: Money,
    /// What it comes to since. The rest is owed no more, though nobody paid it.
    pub after: Money,
    /// Who did that last.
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

/// The day of the bill of `one` and what it comes to now, if it is still less and no other list shows
/// why. `side` is its item, if that is still there and can be read.
fn stands(
    one: &LoweredBill,
    side: Option<&Side>,
    is_recent: IsRecent<'_>,
) -> Option<(Date, Money)> {
    let gone = (one.bill.on, one.after);
    let Some(side) = side else {
        return Some(gone);
    };
    let bill = side.bill_in(one.bill.on, one.place);
    let on = bill.map_or(one.bill.on, |bill| bill.id.on);
    // What is said of the day that a bill had is about the one that has it now.
    let is_anothers = bill.is_none() && side.has_bill(on);
    let did_a_member_speak = side.did_a_member_speak_of_item(on, one.at)
        || !is_anothers && side.did_a_member_speak(on, one.at);
    if did_a_member_speak {
        return None;
    }
    // Listed with what agents said of items, for as long as they say it.
    let is_said_of_item = one.item_said_at.is_some_and(|said_at| {
        let mut of_item = side.said_of_item(on);
        of_item.any(|word| {
            word.by.weight() != Weight::Member && word.at >= said_at && is_recent(word.at)
        })
    });
    if is_said_of_item {
        return None;
    }
    let Some(bill) = bill else {
        // An agent's answer for a bill that is gone is listed with what agents closed.
        let answer = side.answer(on).filter(|_| !is_anothers);
        let is_listed = answer.is_some_and(|answer| {
            answer.answer.said != BillSaid::StillOwed
                && answer.by.agent.is_some()
                && is_recent(answer.at)
        });
        return (!is_listed).then_some(gone);
    };
    let let_go = match side.let_go(bill) {
        (_, LetGoBy::Nobody | LetGoBy::Mark { .. }) => 0,
        // An older word of a member's lets go of what the entry says, if the agent brought the bill
        // under it, and else of nothing that is the agent's doing.
        (minor, LetGoBy::Member) => {
            let by_agent = bill
                .amount
                .minor_units
                .saturating_sub(one.after.minor_units);
            minor.min(by_agent.max(0))
        }
        (_, LetGoBy::Answer(at)) if is_recent(at) => 0,
        (minor, LetGoBy::Answer(_) | LetGoBy::Outside(_) | LetGoBy::Unsaid) => minor,
    };
    let now = Money {
        minor_units: bill.amount.minor_units.saturating_sub(let_go),
        ..bill.amount
    };
    let is_less = now.currency != one.before.currency || now.minor_units < one.before.minor_units;
    is_less.then_some((on, now))
}

impl LoweredByAgents {
    /// Those of `entries`, the first first, that `filter` takes and that still say something: each
    /// bill once, from the most it came to.
    pub(super) fn of(
        entries: &[LoweredBill],
        stored: &StoredBills,
        month: CalendarMonth,
        filter: &BillFilter,
        is_recent: IsRecent<'_>,
    ) -> Self {
        let taken = entries
            .iter()
            .filter(|one| filter.is_of(one.bill.item) && is_recent(one.at));
        let taken: Vec<&LoweredBill> = taken.collect();
        let items: BTreeSet<PlannedItemId> = taken.iter().map(|one| one.bill.item).collect();
        let sides = if items.is_empty() {
            BTreeMap::new()
        } else {
            stored.sides(&items, month)
        };
        // A bill is the same whatever day of its month it has.
        let mut by_bill: BTreeMap<(BillId, i64), LoweredByAgent> = BTreeMap::new();
        for one in taken {
            let side = sides.get(&one.bill.item);
            let Some((due_on, after)) = stands(one, side, is_recent) else {
                continue;
            };
            let month = BillId {
                on: one.bill.on.first_of_month(),
                ..one.bill
            };
            let bill = (month, one.place);
            let had = by_bill.get(&bill).map(|had| had.before);
            let had = had.filter(|had| had.currency == one.before.currency);
            let most = had.map_or(0, |had| had.minor_units);
            let shown = LoweredByAgent {
                item: one.bill.item,
                name: one.item_name.clone(),
                due_on,
                before: Money {
                    minor_units: one.before.minor_units.max(most),
                    ..one.before
                },
                after,
                lowered_by: BillSaidBy::new(one.by, one.at),
            };
            by_bill.insert(bill, shown);
        }
        let mut shown: Vec<LoweredByAgent> = by_bill.into_values().collect();
        shown.sort_by_key(|one| Reverse(one.lowered_by.at));
        Self {
            others: cut(&mut shown, filter.limit()),
            shown,
        }
    }
}
