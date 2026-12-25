//! The pauses that a member sees among what agents said of items (bill matching design §6). Nothing is
//! held for a paused item, so its money looks free, and nobody owes the bills of the whole months it is
//! paused through. A pause is listed as one, however many bills it is about.

use coffer_domain::bills::Weight;
use coffer_store::{BillPauseAct, BillPauseRecord, ItemBills, LinkMadeBy};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::super::input::dates_between;

/// An agent's pause of an item with bills.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PausedByAgent {
    pub(crate) paused: BillPauseAct,
    /// That an agent took the item up again, when nobody owes some of its bills for that.
    pub(crate) taken_up: Option<BillPauseAct>,
}

impl PausedByAgent {
    /// What an agent did last.
    pub(crate) fn last(&self) -> BillPauseAct {
        self.taken_up.unwrap_or(self.paused)
    }

    /// `pause`, one of those of `bills`, as it is listed on `day`: while it lasts, and once an agent
    /// took the item up again having skipped bills. A member that took it up or spoke of the item
    /// since knows of it.
    pub(crate) fn of(
        bills: &ItemBills,
        pause: &BillPauseRecord,
        day: Date,
        is_recent: impl Fn(Timestamp) -> bool,
    ) -> Option<Self> {
        let is_agents = |act: &BillPauseAct| act.by.weight() != Weight::Member;
        let (first, last, taken_up) = if pause.resumed_in.is_some() {
            let (first, last) = pause.months()?;
            let taken_up = pause.resumed.filter(is_agents)?;
            (first.first_day(), last.first_day(), Some(taken_up))
        } else {
            // A bill of every year has one within the next.
            let a_year_on = day.saturating_add(Span::new().years(1));
            (bills.item.owed_from, a_year_on, None)
        };
        let one = Self {
            paused: pause.paused.filter(is_agents)?,
            taken_up,
        };
        let at = one.last().at;
        let is_listed = is_recent(at) && !did_a_member_speak(bills, at);
        (is_listed && !dates_between(bills, first, last, day).is_empty()).then_some(one)
    }
}

/// Whether a member linked a payment to a bill of the item, answered for one or spoke of the item
/// after `since`.
fn did_a_member_speak(bills: &ItemBills, since: Timestamp) -> bool {
    let answers = bills.records.answers.iter().map(|one| (one.by, one.at));
    let links = bills.records.payments.iter();
    let links = links.filter_map(|one| match one.made_by {
        LinkMadeBy::Person(by) => Some((by, one.created_at)),
        LinkMadeBy::Name | LinkMadeBy::Exact => None,
    });
    let of_item = bills.of_item.iter().map(|one| (one.by, one.at));
    let mut words = answers.chain(links).chain(of_item);
    words.any(|(by, at)| by.weight() == Weight::Member && at > since)
}
