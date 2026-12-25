//! What a bill comes to, before an agent's write and once its payments are matched, and which bills
//! the write left at less (bill matching design §6). This looks at the bills alone, so it needs to
//! know no way to lower one. It refuses nothing: what it finds is written down, and a member sees it
//! on the list of bills.
//!
//! A bill comes to what payments paid of it and what is left to pay. So it stays as it was when
//! payments pay it, and is at less when its amount goes down, when it goes away unpaid, and when an
//! agent's word closes it. What another list shows as well is written down all the same, since what
//! that list goes by may be taken back or go with the item: whoever reads the entries leaves those out.
//!
//! The bills of the months to come are the agent's to plan, as long as nothing is linked to them and
//! nobody answered for them.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{Bill, BillId, BillSaid, Bills, DueDate, Weight};
use coffer_domain::identity::Actor;
use coffer_domain::ids::TransactionId;
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanItemType};
use coffer_store::{
    BillAnswerRecord, BillItemAnswer, BillItemSaid, BillsThen, ItemBills, LinkMadeBy, LoweredBill,
    ReachedBills, StoreError, StoreTx,
};
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp};

use super::super::Matcher;
use super::super::input::ReadItem;
use super::super::kept::Places;
use super::super::whose::Speaker;
use super::{PausedByAgent, Payments, Plan, is_open};

/// For how long the lists show what an agent said.
const LISTED: SignedDuration = SignedDuration::from_hours(30 * 24);

/// Whose word let go of what nobody paid of a bill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LetGoBy {
    /// Nothing of it is let go.
    Nobody,
    Member,
    /// A mark "approximate" that stands: what is left is free, as whoever marked it said.
    Mark {
        /// When an agent said it, if one did.
        by_agent: Option<Timestamp>,
    },
    /// An agent's answer for this bill.
    Answer(Timestamp),
    /// An agent said that the item is paid where coffer can't see.
    Outside(Timestamp),
    /// A mark that was taken off since.
    Unsaid,
}

/// An item's bills at one moment, as if it were taken up again that day where it is paused: a pause
/// frees them for good only of the whole months between.
pub(crate) struct Side {
    bills: ItemBills,
    /// Every bill the plan has.
    dates: Vec<DueDate>,
    /// The payments that count for its bills.
    counting: BTreeSet<TransactionId>,
    stand: Bills,
}

impl Side {
    /// `None` for a goal, which has no bills.
    pub(crate) fn new(then: BillsThen, (day, month): (Date, CalendarMonth)) -> Option<Self> {
        let BillsThen {
            mut bills,
            payments,
        } = then;
        if bills.item.schedule.item_type() == PlanItemType::Goal {
            return None;
        }
        bills.item.active = true;
        for pause in &mut bills.records.pauses {
            pause.resumed_in.get_or_insert(month);
        }
        let counting = payments.iter().filter(|row| !row.may_be_duplicate);
        let counting = counting.map(|row| row.transaction).collect();
        let item = bills.item.id;
        let read = vec![ReadItem::Whole(Box::new(bills.clone()))];
        let plan = Plan::new(read, day, BTreeSet::new());
        let mut paid = Payments::default();
        paid.add(payments);
        let stand = plan.bills(&mut paid);
        let mut dates = plan.household.dates;
        Some(Self {
            bills,
            dates: dates.remove(&item).unwrap_or_default(),
            counting,
            stand,
        })
    }

    fn get(&self, on: Date) -> Option<&Bill> {
        let item = self.bills.item.id;
        self.stand.get(BillId { item, on })
    }

    /// The days of the month of `on` that have a bill, in order.
    fn days_beside(&self, on: Date) -> impl Iterator<Item = Date> {
        let days = self.dates.iter().map(DueDate::on);
        days.filter(move |day| day.first_of_month() == on.first_of_month())
    }

    /// Which bill of its month that of `on` is, 0 for the first.
    fn place(&self, on: Date) -> i64 {
        let before = self.days_beside(on).filter(|day| *day < on);
        before.fold(0, |place, _| place + 1)
    }

    /// The bill that was in `place` of the month of `on`, as [`Places`] has it: whatever became of the
    /// days, the first of a month is its first and the second its second. `None` once the month has
    /// fewer.
    pub(crate) fn bill_in(&self, on: Date, place: i64) -> Option<&Bill> {
        let mut days = self.days_beside(on);
        self.get(days.nth(usize::try_from(place).ok()?)?)
    }

    pub(crate) fn has_bill(&self, on: Date) -> bool {
        self.get(on).is_some()
    }

    pub(crate) fn answer(&self, on: Date) -> Option<&BillAnswerRecord> {
        let mut answers = self.bills.records.answers.iter();
        answers.find(|one| one.answer.bill.on == on)
    }

    /// What is said of the item as a whole that is about the bill of `on`.
    pub(crate) fn said_of_item(&self, on: Date) -> impl Iterator<Item = &BillItemAnswer> {
        let of_item = self.bills.of_item.iter();
        of_item.filter(move |one| {
            let is_over = matches!(
                one.said,
                BillItemSaid::Ended {
                    schedule_changed: true,
                    ..
                }
            );
            one.from <= on && !is_over
        })
    }

    /// Whether a member spoke of the item after `since`, in words that are about the bill of `on`.
    pub(crate) fn did_a_member_speak_of_item(&self, on: Date, since: Timestamp) -> bool {
        let mut of_item = self.said_of_item(on);
        of_item.any(|one| one.by.weight() == Weight::Member && one.at > since)
    }

    /// Whether a member linked a payment to the bill of `on` or answered for it after `since`.
    pub(crate) fn did_a_member_speak(&self, on: Date, since: Timestamp) -> bool {
        let answer = self.answer(on).map(|one| (one.by, one.at));
        let links = self.bills.records.payments.iter();
        let links = links.filter(|one| one.bill.on == on);
        let links = links.filter_map(|one| match one.made_by {
            LinkMadeBy::Person(by) => Some((by, one.created_at)),
            LinkMadeBy::Name | LinkMadeBy::Exact => None,
        });
        let mut words = answer.into_iter().chain(links);
        words.any(|(by, at)| by.weight() == Weight::Member && at > since)
    }

    /// Whether somebody linked a payment to the bill of `on` or answered for it.
    fn is_spoken_of(&self, on: Date) -> bool {
        let mut links = self.bills.records.payments.iter();
        links.any(|one| one.bill.on == on) || self.answer(on).is_some()
    }

    /// How much of `bill` nobody paid and is let go, and by whose word. What is said to be paid
    /// outside lets go of a bill before its day too, as no write marks that day.
    pub(crate) fn let_go(&self, bill: &Bill) -> (i64, LetGoBy) {
        let unpaid = bill.amount.minor_units.saturating_sub(bill.paid_minor);
        let answer = self.answer(bill.id.on);
        let is_owed = answer.is_some_and(|one| one.answer.said == BillSaid::StillOwed);
        let is_closed = !is_open(bill);
        let is_whole = bill.payments.iter().any(|link| link.closes)
            || bill.is_approximate && bill.paid_minor > 0;
        let mut of_item = self.said_of_item(bill.id.on);
        let outside = of_item.find(|one| one.said == BillItemSaid::PaidOutside);
        let by = if unpaid <= 0 {
            LetGoBy::Nobody
        } else if let Some(answer) = answer.filter(|_| is_closed && !is_owed)
            && (answer.by.weight() == Weight::Member || !is_whole)
        {
            match answer.by.weight() {
                Weight::Member => LetGoBy::Member,
                _ => LetGoBy::Answer(answer.at),
            }
        } else if is_closed && is_whole {
            match self.bills.said_mark().filter(|mark| mark.approximate) {
                Some(mark) => LetGoBy::Mark {
                    by_agent: (mark.by.weight() != Weight::Member).then_some(mark.at),
                },
                None => LetGoBy::Unsaid,
            }
        } else if let Some(outside) = outside.filter(|_| !is_owed) {
            match outside.by.weight() {
                Weight::Member => LetGoBy::Member,
                _ => LetGoBy::Outside(outside.at),
            }
        } else {
            LetGoBy::Nobody
        };
        let let_go = if by == LetGoBy::Nobody { 0 } else { unpaid };
        (let_go, by)
    }

    /// What `bill` comes to, given that `counted` before of what doesn't now: what a member's word
    /// or a mark let go of is as good as paid.
    fn comes_to(&self, bill: &Bill, counted: i64) -> Money {
        let let_go = match self.let_go(bill) {
            (_, LetGoBy::Nobody | LetGoBy::Member | LetGoBy::Mark { .. }) => 0,
            (minor, LetGoBy::Answer(_) | LetGoBy::Outside(_) | LetGoBy::Unsaid) => {
                minor.saturating_sub(counted).max(0)
            }
        };
        Money {
            minor_units: bill.amount.minor_units.saturating_sub(let_go),
            ..bill.amount
        }
    }

    /// What `bill`, which is gone now, came to: with it goes what the lists said an agent let go of
    /// since `since`, but for that it was asked for whole.
    fn came_to(&self, bill: &Bill, since: Timestamp) -> Money {
        let (let_go, by) = self.let_go(bill);
        let is_shown = match by {
            LetGoBy::Nobody => true,
            LetGoBy::Member | LetGoBy::Unsaid => false,
            LetGoBy::Mark { by_agent } => by_agent.is_some_and(|at| at >= since),
            LetGoBy::Answer(at) | LetGoBy::Outside(at) => at >= since,
        };
        Money {
            minor_units: bill.amount.minor_units - if is_shown { 0 } else { let_go },
            ..bill.amount
        }
    }

    /// What was linked to the bill of `on` by payments that the write `touched` and that count for
    /// nothing now. They may have counted before.
    fn may_have_counted(&self, on: Date, touched: &Touched) -> i64 {
        let links = self.bills.records.payments.iter();
        let links = links.filter(|one| {
            let is_touched = touched.items.contains(&one.bill.item)
                || touched.payments.contains(&one.transaction);
            one.bill.on == on && is_touched && !self.counting.contains(&one.transaction)
        });
        links.fold(0, |all, one| all.saturating_add(one.amount_minor))
    }
}

/// What a write touched without changing an item's bills themselves.
struct Touched {
    payments: BTreeSet<TransactionId>,
    items: BTreeSet<coffer_domain::ids::PlannedItemId>,
}

/// What a bill came to and comes to, the day it is listed under, and when the agent said of the
/// whole item what let go of it.
struct Lowered {
    on: Date,
    /// Which bill of its month it is, before as after.
    place: i64,
    before: Money,
    after: Money,
    item_said_at: Option<Timestamp>,
}

/// The bills of `before` that come to less in `after`. An item that is gone has no `after`.
fn lowered(
    before: &Side,
    after: Option<&Side>,
    touched: &Touched,
    (day, month): (Date, CalendarMonth),
    since: Timestamp,
) -> Vec<Lowered> {
    let places = after.map(|after| {
        let (was, is) = (&before.bills, &after.bills);
        Places::between((was, &before.dates), (is, &after.dates), day)
    });
    let is_later = |on: Date| CalendarMonth::of(on).is_ok_and(|of| of > month);
    let is_one_off = before.bills.item.schedule.item_type() == PlanItemType::OneOff;
    let bills = before.stand.iter().filter_map(|bill| {
        let on = bill.id.on;
        let to = places.as_ref().and_then(|places| places.of(on));
        let now = after.zip(to);
        let is_spoken_of =
            before.is_spoken_of(on) || now.is_some_and(|(after, to)| after.is_spoken_of(to));
        if is_later(on) && !is_spoken_of {
            return None;
        }
        // A one-off that goes to a later month is owed no more now, and is the agent's to plan there.
        let now = now.filter(|(_, to)| !is_one_off || is_later(on) || !is_later(*to));
        let now = now.and_then(|(after, to)| Some((after, after.get(to)?)));
        let (on, was, is) = match now {
            Some((after, now)) => {
                let counted = before.may_have_counted(on, touched);
                let was = before.comes_to(bill, counted);
                let mut is = after.comes_to(now, 0);
                // The agent gave the bill a day that a member's "paid outside" is about, which said
                // nothing of the day it had.
                if let (unpaid, LetGoBy::Member) = after.let_go(now) {
                    let is_a_members = |by: coffer_store::SaidBy| by.weight() == Weight::Member;
                    let mut said = before.said_of_item(on);
                    let was_said = said
                        .any(|one| one.said == BillItemSaid::PaidOutside && is_a_members(one.by));
                    let answer = after.answer(now.id.on);
                    if !was_said && !answer.is_some_and(|one| is_a_members(one.by)) {
                        is.minor_units = now.amount.minor_units.saturating_sub(unpaid);
                    }
                }
                (now.id.on, was, is)
            }
            None => {
                let paid = bill.paid_minor.min(bill.amount.minor_units);
                let is = Money {
                    minor_units: paid,
                    ..bill.amount
                };
                (on, before.came_to(bill, since), is)
            }
        };
        let is_less = was.currency != is.currency || is.minor_units < was.minor_units;
        let item_said = after.and_then(|after| {
            let mut words = after.said_of_item(on);
            words.find(|one| {
                one.by.weight() != Weight::Member && !before.bills.of_item.contains(one)
            })
        });
        (is_less && was.minor_units > 0).then_some(Lowered {
            on,
            place: before.place(bill.id.on),
            before: was,
            after: is,
            item_said_at: item_said.map(|one| one.at),
        })
    });
    bills.collect()
}

impl Matcher {
    /// Writes down each bill of what the write of `agent` `reached` that it left at less than it
    /// came to.
    ///
    /// # Errors
    ///
    /// Storage failures, an item that can't be read any more included.
    pub(in crate::bills) async fn write_lowered(
        &self,
        tx: &mut StoreTx,
        agent: &Actor,
        day: Date,
        reached: ReachedBills,
    ) -> Result<(), StoreError> {
        let now = self.clock.now();
        let since = now.saturating_sub(LISTED).unwrap_or(Timestamp::MIN);
        let month = CalendarMonth::of(day).map_err(|_| StoreError::Invalid("no such month"))?;
        let mut both = Vec::new();
        for before in reached.before {
            let after = match tx.bills_then(before.bills.item.id, month).await {
                Ok(after) => Some(after),
                Err(StoreError::NotFound) => None,
                Err(error) => return Err(error),
            };
            both.push((before, after));
        }
        for item in reached.others {
            match tx.bills_then(item, month).await {
                Ok(bills) => both.push((bills.clone(), Some(bills))),
                Err(error) if error.is_database_fault() => return Err(error),
                // One that can't be read is nobody's to answer for until it can.
                Err(_) => {}
            }
        }
        let touched = Touched {
            payments: reached.payments,
            items: reached.items,
        };
        let by = Speaker::of(agent).said_by();
        for (mut before, after) in both {
            if after.is_none() {
                // With the item goes the line that says it was paused, so the bills are listed that
                // this pause freed.
                let bills = &mut before.bills;
                let mut pauses = std::mem::take(&mut bills.records.pauses);
                pauses.retain(|one| PausedByAgent::of(bills, one, day, |at| at >= since).is_none());
                bills.records.pauses = pauses;
            }
            let (item, item_name) = (&before.bills.item.id, &before.bills.item.name);
            let (item, item_name) = (*item, item_name.as_str().to_owned());
            let Some(before) = Side::new(before, (day, month)) else {
                continue;
            };
            let after = after.and_then(|after| Side::new(after, (day, month)));
            for one in lowered(&before, after.as_ref(), &touched, (day, month), since) {
                let entry = LoweredBill {
                    bill: BillId { item, on: one.on },
                    place: one.place,
                    item_name: item_name.clone(),
                    before: one.before,
                    after: one.after,
                    by,
                    at: now,
                    item_said_at: one.item_said_at,
                };
                tx.add_lowered_bill(&entry).await?;
            }
        }
        Ok(())
    }
}

impl super::StoredBills {
    /// The items of `of` that can be read, as each stands.
    pub(crate) fn sides(
        &self,
        of: &BTreeSet<coffer_domain::ids::PlannedItemId>,
        month: CalendarMonth,
    ) -> BTreeMap<coffer_domain::ids::PlannedItemId, Side> {
        let items = self.items().filter(|bills| of.contains(&bills.item.id));
        let sides = items.filter_map(|bills| {
            let linked = bills.records.payments.iter();
            let rows = linked.filter_map(|one| self.payments.get(&one.transaction));
            // A payment linked to two bills is one.
            let rows: BTreeMap<_, _> = rows.map(|row| (row.transaction, row.clone())).collect();
            let then = BillsThen {
                bills: bills.clone(),
                payments: rows.into_values().collect(),
            };
            Some((bills.item.id, Side::new(then, (self.day(), month))?))
        });
        sides.collect()
    }
}
