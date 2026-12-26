//! What a request says once for all of an item's bills: that it ended, that it is paid where coffer
//! can't see, and that it costs now what a payment paid. The end and the amount go through the one
//! way a plan changes, [`change_in`], and nothing here ever changes what was paid or settled.

use coffer_domain::bills::{Bill, BillId, BillSaid};
use coffer_domain::identity::Actor;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::Money;
use coffer_domain::plan::{
    CalendarMonth, EffectiveFrom, PlanDirection, PlanItemType, PlanSchedule, PlanSpending,
    validate_as_of,
};
use coffer_store::{BillItemAnswer, BillItemSaid, PlannedItemRecord, StoreTx};
use jiff::Timestamp;
use jiff::civil::Date;

use super::outcome::is_closed_by_payments;
use super::refused::{a_few, paid_for_less};
use super::written::Written;
use super::{BillAnswersInput, BillPaidByInput, NO_BILL, conflict};
use crate::bills::PlanBefore;
use crate::bills::stored::{StoredBills, is_open};
use crate::bills::whose::{About, Speaker, members_open_bill};
use crate::http::problem::ProblemCode;
use crate::ledger::LedgerError;
use crate::ledger::plan_items::{Changed, CheckedPatch, PlannedItemPatch, change_in, invalid};
use crate::ledger::transactions::Patch;

const NOT_A_BILL: &str = "the item is no bill this month, so this can't be said of it: change its \
     plan instead";
const ONE_DATE: &str = "a one-off has one bill, so it doesn't end: say `skipped` of that one";
const CHANGED_SINCE: &str = "somebody changed the item's schedule since it was said to have ended, \
     so its end isn't put back over that: change its `schedule` with `updatePlannedItem`";

const TOO_FAR: &str = "`becomes_planned` can't be said of a bill after next month: a new amount \
     counts from this month or the next, and would change the bills in between, of which nothing \
     was said. Send the payment without it, and change the item's `amount` with \
     `updatePlannedItem` if those bills cost that too, or else once the bill's month is the next";

fn told(why: String) -> LedgerError {
    LedgerError::BillConflict(ProblemCode::Conflict, why)
}

fn is_settled(months: &[CalendarMonth]) -> LedgerError {
    let months = a_few(months.iter());
    told(format!(
        "the item is settled for {months}, and this would change that: take the settlement back \
         first, or say it of a later day"
    ))
}

/// Writes what is said of one item, after what the same request says of its payments and bills.
pub(super) struct OfItem<'a> {
    pub(super) tx: &'a mut StoreTx,
    pub(super) actor: &'a Actor,
    pub(super) item: PlannedItemId,
    pub(super) now: Timestamp,
    pub(super) today: Date,
    pub(super) month: CalendarMonth,
    /// The bills as the rest of the request left them.
    pub(super) stored: &'a StoredBills,
    pub(super) written: &'a mut Written,
}

impl OfItem<'_> {
    /// Whether any of it was new.
    pub(super) async fn write(mut self, asked: &BillAnswersInput) -> Result<bool, LedgerError> {
        let mut is_new = false;
        if let Some(one) = asked.paid_by.iter().find(|one| one.becomes_planned) {
            is_new |= self.costs_now(one).await?;
        }
        is_new |= self.paid_outside(&asked.paid_outside_from).await?;
        is_new |= self.ended(&asked.ended_on).await?;
        Ok(is_new)
    }

    fn speaker(&self) -> Speaker {
        Speaker::of(self.actor)
    }

    fn bill(&self, on: Date) -> Option<&Bill> {
        let item = self.item;
        self.stored.bills.get(BillId { item, on })
    }

    /// The item, as long as it is a bill in `month`.
    async fn billed(&mut self, month: CalendarMonth) -> Result<PlannedItemRecord, LedgerError> {
        let record = self.tx.get_planned_item(self.item, self.month).await?;
        let values = record.values_in(month);
        let is_budget = values.spending == Some(PlanSpending::Budget);
        if is_budget || values.direction != PlanDirection::Outflow {
            return Err(LedgerError::Invalid(NOT_A_BILL));
        }
        Ok(record)
    }

    async fn had(
        &mut self,
        is_it: fn(BillItemSaid) -> bool,
    ) -> Result<Option<BillItemAnswer>, LedgerError> {
        let said = self.tx.bill_item_answers(self.item).await?;
        Ok(said.into_iter().find(|one| is_it(one.said)))
    }

    async fn put(
        &mut self,
        said: BillItemSaid,
        from: Date,
        had: Option<&BillItemAnswer>,
    ) -> Result<(), LedgerError> {
        let one = BillItemAnswer {
            item: self.item,
            said,
            from,
            by: self.speaker().said_by(),
            at: self.now,
        };
        self.tx.put_bill_item_answer(&one).await?;
        self.written.answers_before.extend(had.map(text_before));
        self.written.answers_after.push(text(&one));
        Ok(())
    }

    async fn delete(&mut self, had: &BillItemAnswer) -> Result<(), LedgerError> {
        self.tx.delete_bill_item_answer(self.item, had.said).await?;
        self.written.answers_before.push(text_before(had));
        Ok(())
    }

    /// Changes the plan, unless that would end a settlement: what is settled stays so.
    async fn change(&mut self, patch: PlannedItemPatch) -> Result<Changed, LedgerError> {
        let patch = CheckedPatch::new(patch)?;
        let when = (self.now, self.today);
        let changed = change_in(self.tx, self.actor, when, self.item, patch).await?;
        if changed.ended.is_empty() {
            return Ok(changed);
        }
        let months = changed.ended.iter().map(|one| one.month);
        Err(is_settled(&months.collect::<Vec<_>>()))
    }

    /// Makes what a payment paid of a bill the planned amount, from the bill's month on, and from
    /// this one at the earliest: no month that is over is planned anew.
    async fn costs_now(&mut self, one: &BillPaidByInput) -> Result<bool, LedgerError> {
        let bill = self.bill(one.due_on).ok_or(LedgerError::Invalid(NO_BILL))?;
        let mut links = bill.payments.iter();
        let link = links.find(|link| link.transaction == one.transaction);
        let amount = Money {
            minor_units: link.ok_or(LedgerError::Invalid(NO_BILL))?.amount_minor,
            currency: bill.amount.currency,
        };
        let of_bill = CalendarMonth::of(one.due_on).map_err(|_| LedgerError::Invalid(NO_BILL))?;
        let mut month = of_bill.max(self.month);
        let is_paid = is_closed_by_payments(bill, self.said(one.due_on));
        let item = self.billed(month).await?;
        // What a bank left of the payment is all the bill costs then, as of one of which nothing else
        // was ever paid. The matching that follows gives it the planned amount, even one that was
        // planned before.
        let bill_id = BillId {
            item: self.item,
            on: one.due_on,
        };
        let forgot = of_bill >= self.month && self.tx.forget_taken_by_banks(bill_id).await?;
        if forgot {
            self.written.corrections.push(one.due_on.to_string());
        }
        // A one-off has one bill, so no other changes with it, and one amount for every month. It
        // keeps that once its own is over, which the change of the plan refuses.
        if item.schedule.item_type() == PlanItemType::OneOff {
            month = self.month;
        } else if month > self.month.next() {
            if item.values_in(month).amount == amount {
                return Ok(forgot);
            }
            return Err(LedgerError::Invalid(TOO_FAR));
        }
        // The bill of a past month still costs what was planned then, and stays open.
        if of_bill >= self.month && !is_paid && !self.speaker().is_member() {
            return Err(paid_for_less(one.due_on));
        }
        let changed = self.change(PlannedItemPatch {
            amount: Some(amount),
            effective_from: Some(EffectiveFrom::Month(month)),
            ..PlannedItemPatch::default()
        });
        Ok(changed.await?.is_new || forgot)
    }

    async fn paid_outside(&mut self, asked: &Patch<Date>) -> Result<bool, LedgerError> {
        let speaker = self.speaker();
        let from = match asked {
            Patch::Absent => return Ok(false),
            Patch::Clear => None,
            Patch::Set(from) => Some(*from),
        };
        let had = self.had(|said| said == BillItemSaid::PaidOutside).await?;
        let is_same = had.map(|had| had.from) == from;
        if is_same && had.is_none_or(|had| from.is_some() && !speaker.takes_over(had.by)) {
            return Ok(false);
        }
        if let Some(had) = &had {
            speaker.stand_above(had.by, had.into())?;
        }
        let Some(from) = from else {
            if let Some(had) = &had {
                self.delete(had).await?;
            }
            return Ok(true);
        };
        validate_as_of(from).map_err(invalid)?;
        self.billed(self.month).await?;
        let records = self.tx.bill_records_of_item(self.item).await?;
        // An agent can take its own word back, so only payments and a member's close a bill here.
        let is_closed = |on| {
            let mut answers = records.answers.iter();
            let is_a_members =
                answers.any(|one| one.answer.bill.on == on && one.by.agent.is_none());
            self.bill(on).is_some_and(|bill| {
                is_closed_by_payments(bill, None) || is_a_members && !is_open(bill)
            })
        };
        speaker.take_away(members_open_bill(&records, from, is_closed))?;
        self.put(BillItemSaid::PaidOutside, from, had.as_ref())
            .await?;
        Ok(true)
    }

    async fn ended(&mut self, asked: &Patch<Date>) -> Result<bool, LedgerError> {
        if *asked == Patch::Absent {
            return Ok(false);
        }
        let had = self.had(|said| matches!(said, BillItemSaid::Ended { .. }));
        let had = had.await?;
        match asked {
            Patch::Set(on) => self.ends(*on, had).await,
            Patch::Clear | Patch::Absent => match had {
                Some(had) => self.goes_on(&had).await,
                None => Ok(false),
            },
        }
    }

    /// Has the item's last schedule end before `on`, which takes away every bill since. One that was
    /// paid shows that the item hadn't ended, so then it is refused.
    async fn ends(&mut self, on: Date, had: Option<BillItemAnswer>) -> Result<bool, LedgerError> {
        let speaker = self.speaker();
        let stands = had.as_ref().and_then(StandingEnd::of);
        if let Some(StandingEnd { said, .. }) = stands {
            if said.from == on && !speaker.takes_over(said.by) {
                return Ok(false);
            }
            // An end that leaves the schedule as it is, is refused nowhere else.
            speaker.stand_above(said.by, said.into())?;
        }
        validate_as_of(on).map_err(invalid)?;
        let day_before = on.yesterday().map_err(|_| LedgerError::Invalid(NO_BILL))?;
        let item = self.billed(self.month).await?;
        let (last, from) = self.last_schedule(&item);
        let PlanSchedule::Recurring {
            anchor_on, end_on, ..
        } = last
        else {
            return Err(LedgerError::Invalid(ONE_DATE));
        };
        if on <= anchor_on {
            return Err(told(format!(
                "the item's schedule begins on {anchor_on}, so it can end from the day after that \
                 on: say `skipped` of a bill that wasn't owed, take back a schedule that waits to \
                 begin, or delete an item that never was"
            )));
        }
        let had_end_on = stands.as_ref().map_or(end_on, |one| one.had_end_on);
        // It says when the item ended, and never that it went on for longer than was planned.
        let end = had_end_on.map_or(day_before, |had| had.min(day_before));
        // Its bills from here on are gone, or come back where an earlier end was said before.
        let first = stands.as_ref().map_or(on, |one| on.min(one.said.from));
        let before = self.keep_settled_months(first).await?;
        let paid = before.paid_since(on);
        let changed = self.change(ending(last, Some(end), from)).await;
        match changed {
            // It names one payment that somebody linked, and this names every bill.
            Err(LedgerError::PartsBill(_)) if !paid.is_empty() => {}
            changed => {
                changed?;
            }
        }
        if !paid.is_empty() {
            let paid = a_few(paid.iter());
            return Err(told(format!(
                "the item has bills from {on} on that were paid, those of {paid}, so it hadn't \
                 ended: say a day after them, or first take back what was said of them and name in \
                 `not_paid_by` the payments that aren't this item's"
            )));
        }
        self.keep_settled_months(first).await?;
        let said = BillItemSaid::Ended {
            had_end_on,
            schedule_changed: false,
        };
        self.put(said, on, had.as_ref()).await?;
        Ok(true)
    }

    /// Gives the schedule back the end it had, as long as it is the one that was ended.
    async fn goes_on(&mut self, had: &BillItemAnswer) -> Result<bool, LedgerError> {
        let Some(StandingEnd { had_end_on, .. }) = StandingEnd::of(had) else {
            return Err(conflict(CHANGED_SINCE));
        };
        self.speaker().stand_above(had.by, About::from(had))?;
        let item = self.tx.get_planned_item(self.item, self.month).await?;
        let (last, from) = self.last_schedule(&item);
        self.change(ending(last, had_end_on, from)).await?;
        self.keep_settled_months(had.from).await?;
        self.delete(had).await?;
        Ok(true)
    }

    /// Refuses an end that takes away or gives back bills of a month that was settled: those from
    /// `day` on, as the plan is now. A change of plan only looks at the months from this one on, and
    /// this one can be about a day long past.
    async fn keep_settled_months(&mut self, day: Date) -> Result<PlanBefore, LedgerError> {
        let when = (self.today, self.month);
        let bills = PlanBefore::read(self.tx, self.now, self.item, when).await?;
        let settled = self.tx.settlements_of_item(self.item).await?;
        let months = bills.with_bills_since(day, settled.iter().map(|one| one.month));
        for one in settled.iter().filter(|one| months.contains(&one.month)) {
            self.speaker()
                .stand_above(one.by(), About::Month(one.month))?;
        }
        if months.is_empty() {
            Ok(bills)
        } else {
            Err(is_settled(&months))
        }
    }

    /// What was said of the bill of `on`, by whomever.
    fn said(&self, on: Date) -> Option<BillSaid> {
        let item = self.item;
        let mut answers = self.stored.answers().map(|one| one.answer);
        let said = answers.find(|one| one.bill == BillId { item, on });
        said.map(|one| one.said)
    }

    /// The schedule that says when the item ends, and the month to change it from: the one that
    /// waits for next month, or else this month's.
    fn last_schedule(&self, item: &PlannedItemRecord) -> (PlanSchedule, CalendarMonth) {
        match item.schedules.pending_after(self.month) {
            Some(waiting) => (waiting, self.month.next()),
            None => (item.schedule, self.month),
        }
    }
}

/// That the item ended, as somebody said, while nobody changed its schedule since.
struct StandingEnd<'a> {
    said: &'a BillItemAnswer,
    /// The end the schedule had before, or none if it had none: what taking it back gives it.
    had_end_on: Option<Date>,
}

impl<'a> StandingEnd<'a> {
    /// None once the schedule was changed: what was said before is then over.
    fn of(said: &'a BillItemAnswer) -> Option<Self> {
        match said.said {
            BillItemSaid::Ended {
                had_end_on,
                schedule_changed: false,
            } => Some(Self { said, had_end_on }),
            BillItemSaid::Ended { .. } | BillItemSaid::PaidOutside => None,
        }
    }
}

/// `schedule` with another end, from `month` on.
fn ending(mut schedule: PlanSchedule, end: Option<Date>, month: CalendarMonth) -> PlannedItemPatch {
    if let PlanSchedule::Recurring { end_on, .. } = &mut schedule {
        *end_on = end;
    }
    PlannedItemPatch {
        schedule: Some(schedule),
        effective_from: Some(EffectiveFrom::Month(month)),
        ..PlannedItemPatch::default()
    }
}

fn text(one: &BillItemAnswer) -> String {
    format!("{} {}", one.said.as_str(), one.from)
}

/// Of what is replaced or taken back, whose it was: the entry itself only says who does that.
fn text_before(one: &BillItemAnswer) -> String {
    super::written::by_whom(text(one), one.by)
}
