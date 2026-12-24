//! What a change of plan leaves of the bills already paid (bill matching design §5, §7): each keeps
//! its links and the amount it was paid at.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{BillId, BillLink, BillState, Bills, DueDate, Weight};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanDirection, PlanItemType, PlanSchedule};
use coffer_store::{
    BillAmountRecord, BillAnswerRecord, BillPaymentRecord, BillPaymentScope, ItemBills, StoreError,
    StoreTx,
};
use jiff::Timestamp;
use jiff::civil::Date;

use super::input;
use crate::http::problem::ProblemCode;
use crate::ledger::LedgerError;

const PARTED: &str = "a member or an agent linked a payment to a bill that would have no date any \
     more, or whose payment would pay another bill: unlink that payment first, or make the change \
     from a later month";
const ANSWER_PARTED: &str = "a member or an agent answered for a bill with a payment, and that answer \
     would be left to another bill or replace another answer: choose another day, or make the \
     change from a later month";

/// The bills of one item before its plan changes, read in the transaction that changes it.
pub(crate) struct PlanBefore {
    day: Date,
    month: CalendarMonth,
    bills: ItemBills,
    /// As the plan says them, paused or not.
    dates: Vec<DueDate>,
    /// What each paid bill was paid at.
    paid: BTreeMap<Date, Money>,
    /// Those somebody said are skipped, which a part may have been paid of.
    skipped: BTreeSet<Date>,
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
        let linked = bills.records.payments.iter().map(|one| one.transaction);
        let linked: BTreeSet<TransactionId> = linked.collect();
        let linked: Vec<TransactionId> = linked.into_iter().collect();
        // A payment may pay other items' bills too, and counts for no more than it is.
        let links = tx.bill_payments_of(&linked).await?;
        let links: Vec<BillLink> = links.iter().map(BillPaymentRecord::link).collect();
        let payments = tx
            .payments_for_bills(BillPaymentScope::These(&linked))
            .await?;
        let mut read = input::bill_item(&bills, Vec::new());
        // A paused item's bills were paid all the same.
        read.dates = input::at_kept_amounts(&bills, dates.clone());
        // Nor does it matter whether a one-off's day is before the first that is owed: it may move.
        read.owed_from = Date::MIN;
        // Nobody knows whether a payment that can't be read still pays its bill, so it does.
        let unread = bills.records.payments.iter();
        let unread = unread.filter(|one| {
            let unreadable = &payments.unreadable;
            unreadable.contains(&one.transaction.to_string())
        });
        let unread: BTreeSet<Date> = unread.map(|one| one.bill.on).collect();
        let unread = read.dates.iter().filter(|due| unread.contains(&due.on()));
        let unread: Vec<_> = unread.map(|due| (due.on(), due.amount())).collect();
        let mut all = input::without_payments(day, vec![read], &[&bills]);
        all.payments = input::payments(payments.rows, &links);
        all.links = links;
        let read = Bills::new(&all);
        let paid = read.iter().filter(|bill| bill.state == BillState::Paid);
        let paid = paid.map(|bill| (bill.id.on, bill.amount));
        let paid = paid.chain(unread).collect();
        let skipped = read.iter().filter(|bill| bill.state == BillState::Skipped);
        let skipped = skipped.map(|bill| bill.id.on).collect();
        Ok(Self {
            day,
            month,
            bills,
            dates,
            paid,
            skipped,
        })
    }

    /// Once the plan has changed: moves the links whose dates moved, by their order in the month,
    /// keeps the amount of each paid bill, and has coffer's links to the others judged again. What
    /// people said of a bill moves with what was paid of it, and stays on its date if nothing was.
    /// Records in `changes` the links and answers that moved.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Conflict`] when a payment that somebody linked would lose its bill or be
    /// another's, or what somebody said of a payment's bill would be another's or replace another
    /// answer; storage failures.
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
        let answers = self.bills.records.answers.iter();
        let answered: BTreeSet<Date> = answers.map(|one| one.answer.bill.on).collect();
        if left.iter().any(|link| answered.contains(&link.bill.on)) {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, ANSWER_PARTED));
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
            let is_closed = self.paid.contains_key(&on) || self.skipped.contains(&on);
            if differs && !is_closed {
                let bill = BillId { item, on: to };
                tx.judge_link_again(&BillLink { bill, ..link }, true)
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

    /// The days with a payment, whether or not it counts.
    fn linked_days(&self) -> BTreeSet<Date> {
        let links = self.bills.records.payments.iter();
        links.map(|one| one.bill.on).collect()
    }

    /// Moves what was said of each bill with a payment to the day its bill has now: what was paid
    /// and the word that this was all, say, close it only together. A settlement that gave one ends
    /// with the change of its month's days, so none is that of a settlement any more.
    async fn move_answers(
        &self,
        tx: &mut StoreTx,
        places: &Places,
        changes: AuditChanges,
    ) -> Result<AuditChanges, LedgerError> {
        let linked = self.linked_days();
        let answers = &self.bills.records.answers;
        let goes_to = |on: Date| {
            let to = places.of(on).filter(|_| linked.contains(&on));
            to.unwrap_or(on)
        };
        let days: BTreeSet<Date> = answers
            .iter()
            .map(|one| goes_to(one.answer.bill.on))
            .collect();
        if days.len() < answers.len() {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, ANSWER_PARTED));
        }
        let moving = answers.iter().filter_map(|one| {
            let to = goes_to(one.answer.bill.on);
            (to != one.answer.bill.on).then_some((one, to))
        });
        let moving: Vec<(&BillAnswerRecord, Date)> = moving.collect();
        if moving.is_empty() {
            return Ok(changes);
        }
        for (one, _) in &moving {
            tx.delete_bill_answer(one.answer.bill).await?;
        }
        for (one, to) in &moving {
            let mut moved = **one;
            moved.answer.bill.on = *to;
            tx.put_bill_answer(&moved).await?;
        }
        let said = |one: &BillAnswerRecord, on: Date| format!("{} {on}", one.answer.said.as_str());
        let from = moving.iter().map(|(one, _)| said(one, one.answer.bill.on));
        let to = moving.iter().map(|(one, to)| said(one, *to));
        let [from, to] = [from.collect::<Vec<_>>(), to.collect()].map(|all| all.join(","));
        Ok(changes.change("bill_answers", from, to))
    }

    /// Keeps the amount of each paid bill that the plan now says another of. An amount kept before
    /// goes where its bill went, and goes for good once another bill has its day: no bill is read
    /// at the amount of another.
    async fn keep_amounts(
        &self,
        tx: &mut StoreTx,
        places: &Places,
        planned: &BTreeMap<Date, &DueDate>,
    ) -> Result<(), StoreError> {
        let item = self.bills.item.id;
        // Somebody's word alone stays on its date, and so does what it closed. One whose date is
        // gone may come back, and was paid at this all the same.
        let linked = self.linked_days();
        let goes_to = |on: Date| {
            let is_words = self.paid.contains_key(&on) && !linked.contains(&on);
            if is_words {
                Some(on)
            } else if places.day_is_anothers(on) {
                None
            } else {
                Some(places.of(on).unwrap_or(on))
            }
        };
        let before = self.bills.records.amounts.iter();
        let before: BTreeMap<Date, Money> = before.map(|one| (one.bill.on, one.amount)).collect();
        let paid = self.paid.iter().map(|(on, amount)| (*on, *amount));
        let all = before.iter().map(|(on, amount)| (*on, *amount)).chain(paid);
        let all = all.filter_map(|(on, amount)| Some((on, goes_to(on)?, amount)));
        // Those that stay come first, and one that moves to the same day stands above them.
        let (stay, go): (Vec<_>, Vec<_>) = all.partition(|(on, to, _)| on == to);
        let kept = stay.into_iter().chain(go);
        let mut after: BTreeMap<Date, Money> = kept.map(|(_, to, amount)| (to, amount)).collect();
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

fn is_coffers(link: &BillLink) -> bool {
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

/// The bills whose days can matter to a change of plan: a one-off's too, wherever it is.
fn every_date(bills: &ItemBills, day: Date) -> Vec<DueDate> {
    match one_off_day(bills) {
        Some(on) => input::dates_between(bills, on, on),
        None => input::planned_dates(bills, input::last_day(bills, day)),
    }
}

/// Where a change of plan took the bill of each day.
struct Places {
    /// `None` for a bill that has no day any more.
    went: BTreeMap<Date, Option<Date>>,
    /// The days that a bill of another day has now.
    taken: BTreeSet<Date>,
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
        let taken = moved.filter_map(|(_, to)| *to).collect();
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
        self.taken.contains(&on) && self.of(on).is_none()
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
