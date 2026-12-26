//! What each bill that a write reached came to before it and comes to after it, and what follows for
//! what is written of bills that agents left owed for less (bill matching design §6). This looks at
//! the bills alone, so it needs to know no way to lower one. It refuses nothing: a member sees it on
//! the list of bills.
//!
//! An entry is history: one for each write of an agent and each bill, whether or not another list
//! shows it too. It ends for good once the bill comes to as much again or a member speaks of it.
//!
//! A bill is the same one while the plan's days change: the first of a month is its first, the second
//! its second. The bills of the months to come are the agent's to plan, as long as nothing is linked
//! to them and nobody answered for them.

use std::collections::BTreeSet;
use std::mem::discriminant;

use coffer_domain::bills::{Bill, BillId, BillLink, Bills, DueDate, Weight};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanItemType};
use coffer_store::{
    BillItemSaid, BillPauseRecord, BillPaymentScope, ItemBills, LinkMadeBy, LoweredBill, SaidBy,
    StoreError, StoreTx,
};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::super::input::{self, ReadItem};
use super::super::{Household, Matcher};
use super::whole::{ONE_BY_ONE, item};
use super::{Payments, Plan, is_open, whole};
use crate::ledger::bill_names::listed_from;

/// The days an item has bills on.
#[derive(Clone, Copy)]
struct Days<'a> {
    dates: &'a [DueDate],
    /// It has one bill, the same one whatever month it moves to.
    is_one_off: bool,
}

impl<'a> Days<'a> {
    fn of(household: &'a Household, item: PlannedItemId) -> Self {
        let mut items = whole(&household.read);
        let dates = household.dates.get(&item);
        Self {
            dates: dates.map_or(&[], Vec::as_slice),
            is_one_off: items.any(|one| {
                one.item.id == item && one.item.schedule.item_type() == PlanItemType::OneOff
            }),
        }
    }

    /// The month that the bill of `on` is told by, none for a one-off.
    fn month(self, on: Date) -> Option<Date> {
        (!self.is_one_off).then(|| on.first_of_month())
    }

    /// The day that the bill of `on` has here, which was one of its month by its `place`.
    fn now(self, on: Date, place: i64) -> Option<Date> {
        self.beside(on).nth(usize::try_from(place).ok()?)
    }

    /// Those in the month of `on`, in order.
    fn beside(self, on: Date) -> impl Iterator<Item = Date> {
        let days = self.dates.iter().map(DueDate::on);
        days.filter(move |day| self.month(*day) == self.month(on))
    }

    /// Which bill of its month that of `on` is, 0 for the first.
    fn place(self, on: Date) -> i64 {
        let before = self.beside(on).filter(|day| *day < on);
        before.fold(0, |place, _| place + 1)
    }

    /// Whether the bill of `on` is the one that `entry` is about. A day that has no bill is only
    /// itself.
    fn is_of(self, entry: &LoweredBill, on: Date) -> bool {
        let of = entry.bill.on;
        if self.dates.iter().any(|due| due.on() == on) {
            self.month(of) == self.month(on) && self.place(on) == entry.place
        } else {
            of == on
        }
    }
}

/// An open pause leaves no bill owed for less by itself, as its own line says it. One that an agent
/// began counts as if it weren't there, so whoever ends it lets go of the months it covered. Any
/// other counts as if it ended in `month`, this one: those months are free already.
fn as_if_taken_up(bills: &mut ItemBills, month: CalendarMonth) {
    if bills.item.active {
        return;
    }
    bills.item.active = true;
    let is_agents = |one: &BillPauseRecord| {
        let act = one.paused.filter(|_| one.resumed_in.is_none());
        act.is_some_and(|act| act.by.weight() != Weight::Member)
    };
    let pauses = &mut bills.records.pauses;
    pauses.retain(|one| !is_agents(one));
    for pause in pauses {
        pause.resumed_in.get_or_insert(month);
    }
}

/// The bills of some items at one moment, and of every item that shares a payment with one.
struct Side {
    day: Date,
    plan: Plan,
    stand: Bills,
}

impl Side {
    /// As the bills are on `day`.
    async fn read(
        tx: &mut StoreTx,
        items: &BTreeSet<PlannedItemId>,
        day: Date,
    ) -> Result<Self, StoreError> {
        let month = CalendarMonth::of(day).map_err(|_| StoreError::Invalid("no such month"))?;
        let there = tx.bill_items_among(items).await?;
        let touched = tx.bills_touched().await?;
        let mut read = if there.len() <= ONE_BY_ONE {
            input::read_each(tx, there, month, &touched).await?
        } else {
            // Mostly a write that frees payments for any item: whether an account counts, a biller's
            // name that was confirmed and changes, an item deleted. The triggers of migration 0052
            // note every item then. A few large reads are faster than many small ones.
            let mut every = input::read_items(tx, month, &touched).await?.0;
            every.retain(|one| items.contains(&item(one)));
            every
        };
        for one in &mut read {
            if let ReadItem::Whole(bills) = one {
                as_if_taken_up(bills, month);
            }
        }
        let plan = Plan::new(read, day, BTreeSet::new());
        let linked = plan.links.iter().map(|link| link.transaction);
        let linked: BTreeSet<TransactionId> = linked.collect();
        let linked: Vec<TransactionId> = linked.into_iter().collect();
        let mut payments = Payments::default();
        let scope = BillPaymentScope::These(&linked);
        payments.add(tx.payments_for_bills(scope).await?.rows);
        let stand = plan.bills(&mut payments);
        Ok(Self { day, plan, stand })
    }

    /// `None` for one that isn't there or can't be read.
    fn item(&self, item: PlannedItemId) -> Option<&ItemBills> {
        whole(&self.plan.household.read).find(|one| one.item.id == item)
    }

    fn can_be_read(&self, item: PlannedItemId) -> bool {
        !input::failing(&self.plan.household.read).any(|one| one == item)
    }

    fn days(&self, item: PlannedItemId) -> Days<'_> {
        Days::of(&self.plan.household, item)
    }

    /// The bill that has now the `place` that of `was` had in its month, by its day. A one-off due by
    /// the end of this month that is put off to a later one isn't owed as it was.
    fn same(&self, was: BillId, place: i64) -> Option<BillId> {
        let on = self.days(was.item).now(was.on, place)?;
        let is_later = |day: Date| day.first_of_month() > self.day.first_of_month();
        let is_put_off = is_later(on) && !is_later(was.on);
        (!is_put_off).then_some(BillId { on, ..was })
    }

    /// Whether something is linked to `bill` or somebody answered for it.
    fn is_spoken_of(&self, bill: BillId) -> bool {
        self.item(bill.item).is_some_and(|bills| {
            let records = &bills.records;
            records.payments.iter().any(|one| one.bill == bill)
                || records.answers.iter().any(|one| one.answer.bill == bill)
        })
    }

    /// What payments paid of `bill` and what is left to pay, whoever's word closed it.
    fn comes_to(&self, bill: &Bill) -> Money {
        let of_item = self.item(bill.id.item).into_iter();
        let mut of_item = of_item.flat_map(|bills| &bills.of_item);
        // It lets go of a bill to come too, as no write marks the day that closes it.
        let is_outside = !bill.is_said_owed
            && of_item.any(|one| one.said == BillItemSaid::PaidOutside && one.from <= bill.id.on);
        let left = if is_open(bill) && !is_outside {
            bill.left_minor
        } else {
            0
        };
        Money {
            minor_units: paid_of(bill).minor_units.saturating_add(left),
            ..bill.amount
        }
    }

    /// What was said of the bill of `entry` that a person can say: the answer, the payments linked by
    /// hand, and what is said of the whole item from the day `on` or before, which the bill has now.
    fn words(&self, entry: &LoweredBill, on: Date) -> Vec<(String, SaidBy, Timestamp)> {
        let Some(bills) = self.item(entry.bill.item) else {
            return Vec::new();
        };
        let days = self.days(entry.bill.item);
        let answers = bills.records.answers.iter();
        let answers = answers.filter(|one| days.is_of(entry, one.answer.bill.on));
        let answers = answers.map(|one| (one.answer.said.as_str().to_owned(), one.by, one.at));
        let links = bills.records.payments.iter();
        let links = links.filter(|one| days.is_of(entry, one.bill.on));
        let links = links.filter_map(|one| match one.made_by {
            LinkMadeBy::Person(by) => Some((one.transaction.to_string(), by, one.created_at)),
            LinkMadeBy::Name | LinkMadeBy::Exact => None,
        });
        let of_item = bills.of_item.iter();
        let of_item = of_item.filter(|one| one.from <= on);
        let of_item = of_item.map(|one| {
            let said = format!("{:?} {}", discriminant(&one.said), one.from);
            (said, one.by, one.at)
        });
        answers.chain(links).chain(of_item).collect()
    }

    /// Whether this write refused a payment that was linked to the bill of `entry` `before`. A link of
    /// a paused item stays beside an earlier refusal, as nothing judges it.
    fn refuses_a_link(&self, before: &Self, entry: &LoweredBill) -> bool {
        let item = entry.bill.item;
        let Some((was, is)) = before.item(item).zip(self.item(item)) else {
            return false;
        };
        let links = was.records.payments.iter();
        let mut links = links.filter(|one| before.days(item).is_of(entry, one.bill.on));
        links.any(|link| {
            let refused = is.records.refusals.iter();
            let mut refused = refused.filter(|one| !was.records.refusals.contains(one));
            refused.any(|one| one.transaction == link.transaction)
        })
    }
}

/// What payments paid of `bill`, at most what it asks.
fn paid_of(bill: &Bill) -> Money {
    Money {
        minor_units: bill.paid_minor.min(bill.amount.minor_units),
        ..bill.amount
    }
}

/// Whether a member spoke of the bill of `entry` in the write between `was` and `is`. What is said of
/// the whole item is about the day that the bill has, or had until this write took it away. Only one
/// that was gone already has the day of the entry.
fn is_spoken_of(was: &Side, is: &Side, entry: &LoweredBill) -> bool {
    let of = entry.bill;
    let mut days = [is, was].into_iter().map(|side| side.days(of.item));
    let on = days.find_map(|days| days.now(of.on, entry.place));
    let on = on.unwrap_or(of.on);
    is.item(of.item).is_none()
        || was.words(entry, on) != is.words(entry, on)
        || is.refuses_a_link(was, entry)
}

/// Whether the mark "approximate" that stood before closed the bill as a payment came to pay it: what
/// that didn't pay is no loss.
fn is_freed(was: &Bill, now: &Bill) -> bool {
    let had = |link: &BillLink| was.payments.iter().any(|one| is_same_payment(one, link));
    now.is_approximate && !now.is_said_owed && !is_open(now) && !now.payments.iter().all(had)
}

fn is_same_payment(one: &BillLink, other: &BillLink) -> bool {
    one.transaction == other.transaction
}

/// Which bill of its month `bill` of before is, and what it came to and comes to, if the write that
/// left `is` took something off it.
fn lowered(was: &Side, is: &Side, bill: &Bill) -> Option<(i64, Money, Money)> {
    let (id, before) = (bill.id, was.comes_to(bill));
    let had = was.item(id.item)?;
    let place = was.days(id.item).place(id.on);
    let now = is.same(id, place);
    let is_later = CalendarMonth::of(id.on).ok() > CalendarMonth::of(was.day).ok();
    if is_later && !was.is_spoken_of(id) && !now.is_some_and(|now| is.is_spoken_of(now)) {
        return None;
    }
    // Nobody took a bill away that is only too far ahead to be read, now that nothing is said of it.
    let has = is.item(id.item);
    if now.is_none() && has.is_some_and(|has| id.on > input::last_day(has, is.day)) {
        return None;
    }
    // One that is gone is as paid as it was.
    let after = now.and_then(|now| is.stand.get(now));
    let after = after.map_or(paid_of(bill), |now| {
        if had.is_approximate() && is_freed(bill, now) {
            now.amount
        } else {
            is.comes_to(now)
        }
    });
    let is_less = after.currency != before.currency || after.minor_units < before.minor_units;
    (is_less && before.minor_units > 0).then_some((place, before, after))
}

impl Matcher {
    /// Ends the entries that the write of `asked` ends, and if that is an agent, writes one for each
    /// bill of `items` that comes to less than it did `before`. A bill that is back at what an entry
    /// says it was gets none.
    ///
    /// # Errors
    ///
    /// Storage failures. An item that can't be read is left out until it can.
    pub(in crate::bills) async fn write_lowered(
        &self,
        tx: &mut StoreTx,
        before: &mut StoreTx,
        items: &BTreeSet<PlannedItemId>,
        asked: Option<(SaidBy, Timestamp)>,
    ) -> Result<(), StoreError> {
        let zone = self.zone(tx.household_zone().await?.as_ref());
        let today = self.clock.now().to_zoned_datetime(zone.clone()).date();
        // In another zone, one that is too old to be shown here may still be.
        let since = listed_from(today.saturating_sub(Span::new().days(2)), &zone);
        let since = since.map_err(|_| StoreError::Invalid("no such day"))?;
        let entries = tx.lowered_bills_of(items, since).await?;
        let by_agent = asked.filter(|(by, _)| by.weight() != Weight::Member);
        if entries.is_empty() && by_agent.is_none() {
            return Ok(());
        }
        // Of one day in one zone, so that what the calendar alone changes is on both sides.
        let was = Side::read(before, items, today).await?;
        let is = Side::read(tx, items, today).await?;
        let at = asked.map_or_else(|| self.clock.now(), |(_, at)| at);
        let is_members = asked.is_some() && by_agent.is_none();

        let mut back = BTreeSet::new();
        for (seq, entry) in entries {
            let item = entry.bill.item;
            if !is.can_be_read(item) {
                continue;
            }
            let bill = (item, is.days(item).month(entry.bill.on), entry.place);
            let now = is.same(entry.bill, entry.place);
            let now = now.and_then(|now| is.stand.get(now));
            let now = now.map(|now| is.comes_to(now));
            let is_back = now.is_some_and(|now| {
                now.currency == entry.before.currency && now.minor_units >= entry.before.minor_units
            });
            if is_back {
                back.insert(bill);
            }
            let is_known = is_members && is_spoken_of(&was, &is, &entry);
            // Every later entry of a bill that is back ends too.
            if is_known || back.contains(&bill) {
                tx.end_lowered_bill(seq, at).await?;
            }
        }

        let Some((by, _)) = by_agent else {
            return Ok(());
        };
        for bill in was.stand.iter().filter(|bill| is.can_be_read(bill.id.item)) {
            let Some((place, before, after)) = lowered(&was, &is, bill) else {
                continue;
            };
            let (id, item) = (bill.id, was.item(bill.id.item));
            if back.contains(&(id.item, is.days(id.item).month(id.on), place)) {
                continue;
            }
            let entry = LoweredBill {
                bill: id,
                place,
                item_name: item.map_or_else(String::new, |of| of.item.name.as_str().to_owned()),
                before,
                after,
                by,
                at,
            };
            tx.add_lowered_bill(&entry).await?;
        }
        Ok(())
    }
}
