//! Whose word on a bill stands (bill matching design §6): what a member said themselves, only a
//! member changes or takes back, whichever way an agent comes to it. Every write that a word of a
//! member's can be in the way of asks here: answers and links, settled months, changes of the plan,
//! the mark "approximate" and the deletion of an item.
//!
//! [`Speaker`] weighs one word against another. [`MembersWords`] holds all that members said of an
//! item's bills against what a change of plan left of it, so it needn't know what the change did.

use std::collections::BTreeSet;
use std::fmt;

use coffer_domain::bills::{BillSaid, BillState, Weight};
use coffer_domain::identity::Actor;
use coffer_domain::ids::TransactionId;
use coffer_domain::plan::CalendarMonth;
use coffer_store::{
    BillAnswerRecord, BillHarm, BillItemAnswer, BillItemSaid, BillPaymentRecord, BillRecords,
    ItemBills, LinkMadeBy, OpenedBills, SaidBy,
};
use jiff::civil::Date;

use super::kept::Standing;
use super::naming::BillsStanding;
use crate::http::problem::ProblemCode;
use crate::ledger::{LedgerError, PartedBill};

/// What somebody spoke for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum About {
    Bill(Date),
    Payment(TransactionId),
    /// The bills of a month that was settled.
    Month(CalendarMonth),
    /// Whom the item pays, or whether its amount is approximate.
    Names,
    /// The day from which the item has no bill any more.
    Ended(Date),
    /// The day from which the item is paid where coffer can't see.
    PaidOutside(Date),
    /// Something of the item that can't be read, so nobody can tell whose it is.
    Unreadable,
}

impl From<&BillItemAnswer> for About {
    fn from(one: &BillItemAnswer) -> Self {
        match one.said {
            BillItemSaid::Ended { .. } => Self::Ended(one.from),
            BillItemSaid::PaidOutside => Self::PaidOutside(one.from),
        }
    }
}

/// The first bill from `from` on that isn't closed and that a member answered for or linked a
/// payment to: no agent has it held no more.
pub(crate) fn members_open_bill(
    records: &BillRecords,
    from: Date,
    is_closed: impl Fn(Date) -> bool,
) -> Option<About> {
    let answers = records.answers.iter().filter(|one| is_a_members(one.by));
    let answers = answers.map(|one| one.answer.bill.on);
    let links = records.payments.iter();
    let links = links.filter(|one| is_linked_by_member(one));
    let bills = answers.chain(links.map(|one| one.bill.on));
    let open = bills.filter(|on| *on >= from && !is_closed(*on));
    open.min().map(About::Bill)
}

impl fmt::Display for About {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended(on) => write!(to, "the end of this item on {on}"),
            Self::PaidOutside(from) => {
                write!(to, "how this item is paid from {from} on")
            }
            Self::Bill(on) => write!(to, "the bill of {on}"),
            Self::Payment(payment) => write!(to, "payment {payment}"),
            Self::Month(month) => write!(to, "the bills of {month} by settling it"),
            Self::Names => write!(to, "the names of this bill or whether it is approximate"),
            Self::Unreadable => write!(to, "what can't be read of this item, for all we know,"),
        }
    }
}

/// Whoever asks for a write: a member, or an agent for one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Speaker(SaidBy);

impl Speaker {
    pub(crate) fn of(actor: &Actor) -> Self {
        Self(SaidBy {
            member: actor.member,
            agent: actor.agent(),
        })
    }

    /// Whom what they say is by.
    pub(crate) fn said_by(self) -> SaidBy {
        self.0
    }

    pub(crate) fn is_member(self) -> bool {
        self.0.weight() == Weight::Member
    }

    pub(crate) fn may_change(self, word: SaidBy) -> bool {
        self.0.weight() >= word.weight()
    }

    /// Whether saying what `word` says makes it theirs: a member's word takes the place of an
    /// agent's, even where the two say the same.
    pub(crate) fn takes_over(self, word: SaidBy) -> bool {
        self.0.weight() > word.weight()
    }

    /// Refuses an agent what would change a member's `word`, which is `about` this.
    pub(crate) fn stand_above(self, word: SaidBy, about: About) -> Result<(), LedgerError> {
        if self.may_change(word) {
            return Ok(());
        }
        Err(in_the_way(about))
    }

    /// Refuses an agent what would take away what `a_members` word is about, if there is one.
    pub(crate) fn take_away(self, a_members: Option<About>) -> Result<(), LedgerError> {
        match a_members {
            Some(about) if !self.is_member() => Err(in_the_way(about)),
            Some(_) | None => Ok(()),
        }
    }
}

/// What an agent is told when a member's word is in the way.
fn in_the_way(about: About) -> LedgerError {
    let why = format!(
        "a member spoke for {about} themselves, and an agent can't change that or take it back: \
         leave it as it is and tell the member"
    );
    LedgerError::BillConflict(ProblemCode::AnsweredByMember, why)
}

/// What an agent is told whose write would open bills that members closed, whatever it wrote. One
/// that doesn't read every account can't read the plan, so it isn't told which.
pub(crate) fn opens(opened: &OpenedBills) -> String {
    let named = opened.bills.first().filter(|_| opened.may_be_named);
    let (which, others) = match named {
        Some(one) => {
            let on = one.bill.on;
            let paid = one.paid_by.first();
            let paid = paid.map(|paid| format!(", which payment {paid} pays,"));
            let paid = paid.unwrap_or_default();
            (format!("the bill of {on}{paid}"), opened.bills.len() - 1)
        }
        None => ("a bill".to_owned(), 0),
    };
    if let BillHarm::OwesLess { is_a_members } = opened.harm {
        return owes_less(named.map(|one| one.bill.on), is_a_members);
    }
    let others = match others {
        0 => String::new(),
        1 => ", and so for 1 other bill".to_owned(),
        _ => format!(", and so for {others} other bills"),
    };
    format!(
        "a member said that what was paid of {which} was all of it, and this would leave it \
         unpaid{others}. An agent can't open it again: leave this as it is and tell the member"
    )
}

/// What an agent is told whose write would leave the bill of `on` closed, or owed less, by more than
/// payments paid, where no list shows it.
fn owes_less(on: Option<Date>, is_a_members: bool) -> String {
    let which = on.map_or_else(|| "a bill".to_owned(), |on| format!("the bill of {on}"));
    if is_a_members {
        return format!(
            "a member linked a payment to {which} or answered for it, and this would leave less of \
             it owed than payments paid. An agent can't let go of the rest: leave this as it is and \
             tell the member"
        );
    }
    format!(
        "this would leave {which} owed for less than was planned, and no list would show it. If \
         what was paid was all of it, say `paid_in_full` of it with `answerBills`, in the same \
         request as a new amount; if it won't be paid, say `skipped`; if the item ended, say \
         `ended_on`. A new amount or schedule can also count from next month on. Otherwise leave \
         this as it is and tell the member"
    )
}

fn is_a_members(by: SaidBy) -> bool {
    by.weight() == Weight::Member
}

/// Whether a member linked the payment themselves.
fn is_linked_by_member(link: &BillPaymentRecord) -> bool {
    matches!(link.made_by, LinkMadeBy::Person(by) if is_a_members(by))
}

/// All that members said of the bills of one item, and how the bills they answered for stood, before
/// an agent changed its plan.
pub(super) struct MembersWords {
    links: Vec<BillPaymentRecord>,
    /// Each with the state of its bill, if there was one on its date.
    answers: Vec<(BillAnswerRecord, Option<BillState>)>,
    /// The dates of the bills they said are still owed that are open by the payments that count now,
    /// so money is held for them.
    held: BTreeSet<Date>,
}

impl MembersWords {
    /// What stands in the way of `speaker`: nothing does of a member. `standing` is how the bills
    /// stand by all that was paid, and `now` by what counts now. A payment that is a transfer for a
    /// time still says that its bill was paid, but the money is held again.
    pub(super) fn before(
        speaker: Speaker,
        bills: &ItemBills,
        (standing, now): (&Standing, &BillsStanding),
    ) -> Self {
        let mut words = Self {
            links: Vec::new(),
            answers: Vec::new(),
            held: BTreeSet::new(),
        };
        if speaker.is_member() {
            return words;
        }
        let links = bills.records.payments.iter().copied();
        words.links = links.filter(is_linked_by_member).collect();
        let answers = bills.records.answers.iter().copied();
        let answers = answers.filter(|one| is_a_members(one.by));
        let answers = answers.map(|one| (one, standing.state(one.answer.bill.on)));
        words.answers = answers.collect();
        let owed = words.answers.iter().map(|(one, _)| one.answer);
        let owed = owed.filter(|one| one.said == BillSaid::StillOwed);
        let held = owed.map(|one| one.bill.on).filter(|on| now.is_open(*on));
        words.held = held.collect();
        words
    }

    pub(super) fn is_empty(&self) -> bool {
        self.links.is_empty() && self.answers.is_empty()
    }

    /// `error` as whoever is in the way is told: that a member's word is, when it is one of these.
    pub(super) fn explain(&self, error: LedgerError) -> LedgerError {
        let LedgerError::PartsBill(parted) = &error else {
            return error;
        };
        let is_theirs = match *parted {
            PartedBill::Payment { transaction, on } => {
                let mut links = self.links.iter();
                links.any(|one| (one.transaction, one.bill.on) == (transaction, on))
            }
            PartedBill::Answer { on } => self.answer_on(on).is_some(),
        };
        if !is_theirs {
            return error;
        }
        let why = format!("only a member can do this, as they said it themselves: {parted}");
        LedgerError::BillConflict(ProblemCode::AnsweredByMember, why)
    }

    fn answer_on(&self, on: Date) -> Option<&BillAnswerRecord> {
        let mut answers = self.answers.iter().map(|(one, _)| one);
        answers.find(|one| one.answer.bill.on == on)
    }

    /// Whether each still stands, now that the item is as in `after` and its bills as in `standing`.
    /// A bill's day may have changed, to the one that `went` says, and all that is said of it goes
    /// along. It says `None` for a bill that has no day of its own any more: what is on its old day
    /// is about another bill then, even if it reads the same. What a member's answer closed is closed
    /// still, and what they said is owed and is held `now` is held: a pause would free it.
    ///
    /// # Errors
    ///
    /// [`LedgerError::BillConflict`] naming the first that doesn't.
    pub(super) fn still_stand(
        &self,
        after: &ItemBills,
        (standing, now): (&Standing, &BillsStanding),
        went: impl Fn(Date) -> Option<Date>,
    ) -> Result<(), LedgerError> {
        for one in &self.links {
            let stands = went(one.bill.on).is_some_and(|to| {
                let mut moved = *one;
                moved.bill.on = to;
                after.records.payments.contains(&moved)
            });
            if !stands {
                return Err(in_the_way(About::Payment(one.transaction)));
            }
        }
        for (one, state) in &self.answers {
            let on = one.answer.bill.on;
            let stands = went(on).is_some_and(|to| {
                let mut moved = *one;
                moved.answer.bill.on = to;
                let is_same = state.is_none() || standing.state(to) == *state;
                let is_freed = self.held.contains(&on) && !now.is_open(to);
                after.records.answers.contains(&moved) && is_same && !is_freed
            });
            if !stands {
                return Err(in_the_way(About::Bill(on)));
            }
        }
        Ok(())
    }
}
