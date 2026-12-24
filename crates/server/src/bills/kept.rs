//! What a change of plan leaves of the bills already paid (bill matching design §5, §7): each keeps
//! its links, what was said of it and the amount it was paid at, on whatever day it is due.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{BillId, BillLink, BillState, Bills, DueDate, Weight};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanDirection, PlanItemType, PlanSchedule};
use coffer_store::{
    BillAmountRecord, BillAnswerRecord, BillPaymentRecord, BillPaymentScope, ItemBills, StoreError,
    StoreTx, WhyJudged,
};
use jiff::Timestamp;
use jiff::civil::Date;

use super::input;
use crate::http::problem::ProblemCode;
use crate::ledger::LedgerError;

const PARTED: &str = "a member or an agent linked a payment to a bill that would have no date any \
     more, or whose payment would pay another bill: unlink that payment first, or make the change \
     from a later month";
const ANSWER_PARTED: &str = "a member or an agent answered for a bill whose date another bill would \
     take, which that answer isn't about: choose another day, or make the change from a later month";

/// Which bills of an item its payments or somebody's word closed.
pub(super) struct Standing {
    /// What each paid bill was paid at.
    paid: BTreeMap<Date, Money>,
    /// Those that neither payments nor somebody's word closed, as far as they have a date.
    open: BTreeSet<Date>,
    /// The links to payments filed to another category than their bill's.
    elsewhere: BTreeSet<(TransactionId, Date)>,
}

impl Standing {
    /// How the bills of `dates` stand, whether or not their item is paused: they were paid all the
    /// same.
    ///
    /// # Errors
    ///
    /// Storage failures, including a link of one of its payments that no longer parses.
    pub(super) async fn read(
        tx: &mut StoreTx,
        bills: &ItemBills,
        dates: &[DueDate],
        day: Date,
    ) -> Result<Self, StoreError> {
        let own = &bills.records.payments;
        let linked: BTreeSet<TransactionId> = own.iter().map(|one| one.transaction).collect();
        let linked: Vec<TransactionId> = linked.into_iter().collect();
        // A payment may pay other items' bills too, and counts for no more than it is.
        let links = tx.bill_payments_of(&linked).await?;
        let links: Vec<BillLink> = links.iter().map(BillPaymentRecord::link).collect();
        let payments = tx
            .payments_for_bills(BillPaymentScope::These(&linked))
            .await?;
        let mut read = input::bill_item(bills, Vec::new());
        read.dates = input::at_kept_amounts(bills, dates.to_vec());
        // Nor does it matter whether a one-off's day is before the first that is owed: it may move.
        read.owed_from = Date::MIN;

        let mut paid = BTreeMap::new();
        let mut elsewhere = BTreeSet::new();
        for one in own {
            let on = one.bill.on;
            // A bill that has no date any more was of its month's category too.
            let month = CalendarMonth::of(on).ok();
            let category = month.map(|month| bills.item.values_in(month).category);
            let mut rows = payments.rows.iter();
            let row = rows.find(|row| row.transaction == one.transaction);
            let mut filed = row.into_iter().flat_map(|row| &row.parts);
            if filed.any(|part| part.category.is_some() && part.category != category) {
                elsewhere.insert((one.transaction, on));
            }
            // Nobody knows whether a payment that can't be read still pays its bill, so it does.
            if payments.unreadable.contains(&one.transaction.to_string())
                && let Some(due) = read.dates.iter().find(|due| due.on() == on)
            {
                paid.insert(on, due.amount());
            }
        }

        let mut all = input::without_payments(day, vec![read], &[bills]);
        all.payments = input::payments(payments.rows, &links);
        all.links = links;
        let read = Bills::new(&all);
        let closed = read.iter().filter(|bill| bill.state == BillState::Paid);
        paid.extend(closed.map(|bill| (bill.id.on, bill.amount)));
        let is_closed = |state| matches!(state, BillState::Paid | BillState::Skipped);
        let open = read.iter().filter(|bill| !is_closed(bill.state));
        let open = open.map(|bill| bill.id.on);
        Ok(Self {
            open: open.filter(|on| !paid.contains_key(on)).collect(),
            paid,
            elsewhere,
        })
    }

    /// Whether coffer judges its own `link` again for `why`. Every path asks this, and one that has
    /// no reason judges nothing. The plan's change is a reason only while the bill is open: one that
    /// is closed stays so, and one that has no date any more keeps what was paid of it.
    pub(super) fn is_judged_again(&self, link: &BillLink, why: WhyJudged) -> bool {
        let on = link.bill.on;
        let is_open = self.open.contains(&on);
        match why {
            WhyJudged::Itself => true,
            WhyJudged::Filed => is_open || self.elsewhere.contains(&(link.transaction, on)),
            WhyJudged::Plan => is_open,
        }
    }
}

/// The bills of one item before its plan changes, read in the transaction that changes it.
pub(crate) struct PlanBefore {
    day: Date,
    month: CalendarMonth,
    bills: ItemBills,
    /// As the plan says them, paused or not.
    dates: Vec<DueDate>,
    standing: Standing,
}

impl PlanBefore {
    /// # Errors
    ///
    /// Storage failures, including an unknown item and one with a row that no longer parses, which
    /// is logged with its item: nobody could say then what its bills were paid at.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        item: PlannedItemId,
        day: Date,
        month: CalendarMonth,
    ) -> Result<Self, StoreError> {
        let read = Self::read_all(tx, item, day, month).await;
        if let Err(error) = &read {
            tracing::error!(%item, ?error, "an item can't be changed: its bills can't be read");
        }
        read
    }

    async fn read_all(
        tx: &mut StoreTx,
        item: PlannedItemId,
        day: Date,
        month: CalendarMonth,
    ) -> Result<Self, StoreError> {
        let bills = tx.item_bills(item, month).await?;
        let dates = every_date(&bills, day);
        let standing = Standing::read(tx, &bills, &dates, day).await?;
        Ok(Self {
            day,
            month,
            bills,
            dates,
            standing,
        })
    }

    /// Once the plan has changed: moves the links, the answers and the amounts paid of the bills
    /// whose dates moved, by their order in the month, and has coffer's links to those still open
    /// judged again. Records in `changes` the links and answers that moved.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Conflict`] when a payment that somebody linked would lose its bill or be
    /// another's, or an answer would be another bill's; storage failures.
    pub(crate) async fn keep(
        self,
        tx: &mut StoreTx,
        now: Timestamp,
        changes: AuditChanges,
    ) -> Result<AuditChanges, LedgerError> {
        let item = self.bills.item.id;
        let after = tx.item_bills(item, self.month).await?;
        let dates = every_date(&after, self.day);
        let places = Places::between(&self.bills, &self.dates, &after, &dates);
        let links = self.bills.records.payments.iter();
        let links: Vec<BillLink> = links.map(BillPaymentRecord::link).collect();
        let (left, stay): (Vec<_>, Vec<_>) = links
            .into_iter()
            .partition(|link| places.day_is_anothers(link.bill.on));
        let mut somebodys = stay.iter().filter(|link| !is_coffers(link));
        if somebodys.any(|link| places.is_gone(link.bill.on)) || !left.iter().all(is_coffers) {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, PARTED));
        }
        let changes = self.move_answers(tx, &places, changes).await?;
        // Their bill has no day any more, and another bill has the one it had. What they paid is
        // matched anew.
        for link in &left {
            tx.delete_bill_payment(link.transaction, link.bill).await?;
            super::audit(tx, now, "bill.unlink", link).await?;
        }
        let went = move_links(tx, &stay, &places).await?;

        let before: BTreeMap<Date, &DueDate> =
            self.dates.iter().map(|due| (due.on(), due)).collect();
        let planned: BTreeMap<Date, &DueDate> = dates.iter().map(|due| (due.on(), due)).collect();
        self.keep_amounts(tx, &places, &planned).await?;

        for link in stay.into_iter().filter(is_coffers) {
            let on = link.bill.on;
            // The plan said nothing of a day before the first that is owed, and what was paid then
            // is as it was.
            let Some(was) = before.get(&on) else {
                continue;
            };
            let to = went.get(&(link.transaction, on)).copied().unwrap_or(on);
            let says = |due: &DueDate| (due.amount(), due.category(), due.is_approximate());
            let differs = Some(says(was)) != planned.get(&to).map(|due| says(due));
            if differs && self.standing.is_judged_again(&link, WhyJudged::Plan) {
                let bill = BillId { item, on: to };
                tx.judge_link_again(&BillLink { bill, ..link }, Some(WhyJudged::Plan))
                    .await?;
            }
        }
        if went.is_empty() {
            return Ok(changes);
        }
        let from = went.keys().map(|(payment, on)| format!("{payment} {on}"));
        let to = went
            .iter()
            .map(|((payment, _), on)| format!("{payment} {on}"));
        let [from, to] = [from.collect::<Vec<_>>(), to.collect()].map(|all| all.join(","));
        Ok(changes.change("bill_links", from, to))
    }

    /// Moves what was said of each bill to the day it has now. An answer whose bill has none any
    /// more stays on its date, and counts for nothing until the date comes back. If another bill has
    /// that date now it would close that one, so it may only go if that bill brings the same answer.
    ///
    /// A settlement ends with the change of its month's days, so no answer that moves is that of a
    /// settlement any more.
    async fn move_answers(
        &self,
        tx: &mut StoreTx,
        places: &Places,
        changes: AuditChanges,
    ) -> Result<AuditChanges, LedgerError> {
        let answers = &self.bills.records.answers;
        let said = answers
            .iter()
            .map(|one| (one.answer.bill.on, one.answer.said));
        let said: BTreeMap<Date, _> = said.collect();
        let mut leaving: Vec<(&BillAnswerRecord, Option<Date>)> = Vec::new();
        for one in answers {
            let on = one.answer.bill.on;
            if places.day_is_anothers(on) {
                let comes_from = places.taken.get(&on);
                if comes_from.and_then(|from| said.get(from)) != Some(&one.answer.said) {
                    return Err(LedgerError::Conflict(ProblemCode::Conflict, ANSWER_PARTED));
                }
                leaving.push((one, None));
            } else if let Some(to) = places.of(on).filter(|to| *to != on) {
                leaving.push((one, Some(to)));
            }
        }
        if leaving.is_empty() {
            return Ok(changes);
        }
        for (one, _) in &leaving {
            tx.delete_bill_answer(one.answer.bill).await?;
        }
        let (mut from, mut went) = (Vec::new(), Vec::new());
        for (one, to) in &leaving {
            let said = one.answer.said.as_str();
            from.push(format!("{said} {}", one.answer.bill.on));
            if let Some(to) = to {
                let mut moved = **one;
                moved.answer.bill.on = *to;
                tx.put_bill_answer(&moved).await?;
                went.push(format!("{said} {to}"));
            }
        }
        Ok(changes.change("bill_answers", from.join(","), went.join(",")))
    }

    /// Keeps the amount of each paid bill that the plan now says another of. One goes where its bill
    /// went, stays where its bill has no date any more, as that may come back, and goes for good
    /// once another bill has its day: no bill is read at the amount of another.
    async fn keep_amounts(
        &self,
        tx: &mut StoreTx,
        places: &Places,
        planned: &BTreeMap<Date, &DueDate>,
    ) -> Result<(), StoreError> {
        let item = self.bills.item.id;
        let before = self.bills.records.amounts.iter();
        let before: BTreeMap<Date, Money> = before.map(|one| (one.bill.on, one.amount)).collect();
        // A paid bill was read at the amount kept of it, if one was.
        let mut amounts = before.clone();
        amounts.extend(&self.standing.paid);
        let mut after: BTreeMap<Date, Money> = amounts
            .into_iter()
            .filter(|(on, _)| !places.day_is_anothers(*on))
            .map(|(on, amount)| (places.of(on).unwrap_or(on), amount))
            .collect();
        after.retain(|on, amount| planned.get(on).is_none_or(|due| due.amount() != *amount));
        for on in before.keys().filter(|on| !after.contains_key(on)) {
            tx.delete_bill_amount(BillId { item, on: *on }).await?;
        }
        for (on, amount) in after {
            if before.get(&on) != Some(&amount) {
                let bill = BillId { item, on };
                tx.put_bill_amount(&BillAmountRecord { bill, amount })
                    .await?;
            }
        }
        Ok(())
    }
}

pub(super) fn is_coffers(link: &BillLink) -> bool {
    link.basis.weight() == Weight::Coffer
}

/// The day a one-off that is a bill is due, however far.
fn one_off_day(bills: &ItemBills) -> Option<Date> {
    let PlanSchedule::OneOff { on } = bills.item.schedule else {
        return None;
    };
    let month = CalendarMonth::of(on).ok()?;
    let is_bill = bills.item.values_in(month).direction == PlanDirection::Outflow;
    is_bill.then_some(on)
}

/// The bills whose days can matter on `day`: a one-off's too, wherever it is.
pub(super) fn every_date(bills: &ItemBills, day: Date) -> Vec<DueDate> {
    match one_off_day(bills) {
        Some(on) => input::dates_between(bills, on, on),
        None => input::planned_dates(bills, input::last_day(bills, day)),
    }
}

/// Where a change of plan took the bill of each day.
struct Places {
    /// `None` for a bill that has no day any more.
    went: BTreeMap<Date, Option<Date>>,
    /// The days that a bill of another day has now, each with the day that one had.
    taken: BTreeMap<Date, Date>,
}

impl Places {
    /// The first bill of a month is its first afterwards, and a one-off's only one is the other.
    fn between(
        before: &ItemBills,
        dates_before: &[DueDate],
        after: &ItemBills,
        dates_after: &[DueDate],
    ) -> Self {
        let mut went = BTreeMap::new();
        if before.item.schedule.item_type() == PlanItemType::OneOff {
            went.extend(one_off_day(before).map(|from| (from, one_off_day(after))));
        } else {
            let after = input::by_month(dates_after);
            for (month, before) in input::by_month(dates_before) {
                let mut after = after.get(&month).into_iter().flatten().copied();
                went.extend(before.into_iter().map(|from| (from, after.next())));
            }
        }
        let moved = went.iter().filter(|(from, to)| Some(**from) != **to);
        let taken = moved.filter_map(|(from, to)| Some(((*to)?, *from)));
        let taken = taken.collect();
        Self { went, taken }
    }

    fn of(&self, on: Date) -> Option<Date> {
        self.went.get(&on).copied().flatten()
    }

    /// Whether the bill of that day has no day any more.
    fn is_gone(&self, on: Date) -> bool {
        self.went.get(&on) == Some(&None)
    }

    /// Whether another bill has that day now, and the one that had it, if any, no other.
    fn day_is_anothers(&self, on: Date) -> bool {
        self.taken.contains_key(&on) && self.of(on).is_none()
    }
}

/// Moves each of `links` with its bill, and answers where each that moved went, by its payment and
/// the day it was on. The bills of a month keep their order, so once the links that go first are
/// gone each finds its day free.
async fn move_links(
    tx: &mut StoreTx,
    links: &[BillLink],
    places: &Places,
) -> Result<BTreeMap<(TransactionId, Date), Date>, LedgerError> {
    let taken = links.iter().map(|one| (one.transaction, one.bill.on));
    let mut taken: BTreeSet<(TransactionId, Date)> = taken.collect();
    let moving = links.iter().filter_map(|one| {
        let to = places.of(one.bill.on)?;
        (to != one.bill.on).then_some((one.transaction, one.bill, to))
    });
    let mut waiting: Vec<_> = moving.collect();
    let mut went = BTreeMap::new();
    while !waiting.is_empty() {
        let mut left = Vec::new();
        for &(payment, bill, to) in &waiting {
            if taken.contains(&(payment, to)) {
                left.push((payment, bill, to));
                continue;
            }
            tx.move_bill_payment(payment, bill, to).await?;
            taken.remove(&(payment, bill.on));
            taken.insert((payment, to));
            went.insert((payment, bill.on), to);
        }
        if left.len() == waiting.len() {
            return Err(LedgerError::Internal("the bills of a month changed places"));
        }
        waiting = left;
    }
    Ok(went)
}
