//! What one request writes of one item's bills, a word at a time. Whose word stands is asked of
//! [`Speaker`]: an agent never changes a member's link, answer or refusal, and a member changes any.
//! What a member says of a bill makes theirs what it rests on: the links of "that was all of it"
//! and the refusals behind "still owed".
//!
//! No bill is paid twice: coffer's own links give way to one made by hand, and links by hand that
//! would pay a bill more than it asks together are refused.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{Bill, BillAnswer, BillId, BillSaid, EARLY_DAYS};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::plan::CalendarMonth;
use coffer_store::{
    BillAnswerRecord, BillPaymentRecord, BillPaymentScope, BillRecords, BillRefusalRecord,
    LinkMadeBy, PaymentRow, SaidBy, SettlementRecord, StoreError, StoreTx,
};
use jiff::civil::Date;
use jiff::{Span, Timestamp};

use super::{BillAnswerInput, BillAnswersInput, BillPaidByInput, NO_BILL};
use crate::bills::stored::StoredBills;
use crate::bills::whose::{About, Speaker};
use crate::http::problem::ProblemCode;
use crate::ledger::LedgerError;

const NO_PAYMENT: &str = "there is no transaction of one of these ids";
const NOT_A_PAYMENT: &str = "one of the transactions can't pay a bill: it isn't there, no money \
     left with it, it is pending, was withdrawn by its bank, is a transfer, is on an account left \
     out of the household's money, or its day is still to come";
const OTHER_CURRENCY: &str = "the payment is in another currency than the bill";
const MORE_THAN_PAID: &str = "`minor_units` is more than the whole payment";

/// The most bills, dates or payments that a refusal names. It counts the others.
const MOST_NAMED: usize = 5;

fn a_few(all: impl ExactSizeIterator<Item: Display>) -> String {
    let others = all.len().saturating_sub(MOST_NAMED);
    let some: Vec<String> = all.take(MOST_NAMED).map(|one| one.to_string()).collect();
    let some = some.join(", ");
    match others {
        0 => some,
        1 => format!("{some} and 1 other"),
        _ => format!("{some} and {others} others"),
    }
}

fn conflict(why: String) -> LedgerError {
    LedgerError::BillConflict(ProblemCode::Conflict, why)
}

fn paid_already(on: Date) -> LedgerError {
    conflict(format!(
        "payments already paid the bill of {on}, so there is nothing to answer: if they aren't \
         this item's, name them in `not_paid_by` of the same request, and if it is owed again, say \
         `still_owed`"
    ))
}

fn nothing_paid(on: Date) -> LedgerError {
    conflict(format!(
        "no payment counts for the bill of {on}, so nothing can have been all of it: name the \
         payment in `paid_by`, or say `paid_another_way` or `skipped`"
    ))
}

/// `others` have so much of `payment` that only `rest` is left.
fn taken(payment: TransactionId, rest: i64, others: &[BillId]) -> LedgerError {
    let others = others.iter();
    let others =
        others.map(|bill| format!("the bill of {} of planned item {}", bill.on, bill.item));
    let others = a_few(others);
    conflict(if rest > 0 {
        format!(
            "somebody linked parts of payment {payment} to other bills, and {rest} minor units of \
             it are left: send at most that in `minor_units`, or first take back what was said of \
             {others}"
        )
    } else {
        format!(
            "somebody linked all of payment {payment} to other bills: first take back what was \
             said of {others}"
        )
    })
}

/// Links by hand of `others` leave only `left` of the bill of `on` to pay.
fn paid_by_others(on: Date, left: i64, others: &[BillPaymentRecord]) -> LedgerError {
    let others = a_few(others.iter().map(|link| link.transaction));
    conflict(if left > 0 {
        format!(
            "somebody linked other payments to the bill of {on}, and {left} minor units of it are \
             left: send at most that in `minor_units`, or first name in `not_paid_by` what isn't \
             this item's of {others}"
        )
    } else {
        format!(
            "the bill of {on} is paid already by payments that somebody linked to it: first name \
             in `not_paid_by` what isn't this item's of {others}"
        )
    })
}

/// Who made a link, unless coffer did.
fn person(link: &BillPaymentRecord) -> Option<SaidBy> {
    match link.made_by {
        LinkMadeBy::Person(by) => Some(by),
        LinkMadeBy::Name | LinkMadeBy::Exact => None,
    }
}

/// The links of the item's bills and those of the payments a request names, read once and kept as
/// the database has them. A payment can have tens of thousands.
#[derive(Default)]
struct Links {
    of_payment: BTreeMap<TransactionId, BTreeMap<BillId, BillPaymentRecord>>,
    of_bill: BTreeMap<BillId, BTreeSet<TransactionId>>,
    /// How much of each payment is linked by hand.
    by_hand: BTreeMap<TransactionId, i64>,
    /// The bills coffer linked each payment to by itself.
    coffers: BTreeMap<TransactionId, BTreeSet<BillId>>,
}

impl Links {
    fn put(&mut self, link: BillPaymentRecord) {
        let (payment, bill) = (link.transaction, link.bill);
        self.remove(payment, bill);
        if person(&link).is_some() {
            *self.by_hand.entry(payment).or_default() += link.amount_minor;
        } else {
            self.coffers.entry(payment).or_default().insert(bill);
        }
        self.of_payment
            .entry(payment)
            .or_default()
            .insert(bill, link);
        self.of_bill.entry(bill).or_default().insert(payment);
    }

    fn remove(&mut self, payment: TransactionId, bill: BillId) {
        let of = self.of_payment.get_mut(&payment);
        let Some(link) = of.and_then(|of| of.remove(&bill)) else {
            return;
        };
        if person(&link).is_some() {
            *self.by_hand.entry(payment).or_default() -= link.amount_minor;
        }
        if let Some(of) = self.coffers.get_mut(&payment) {
            of.remove(&bill);
        }
        if let Some(of) = self.of_bill.get_mut(&bill) {
            of.remove(&payment);
        }
    }

    fn get(&self, payment: TransactionId, bill: BillId) -> Option<BillPaymentRecord> {
        self.of_payment.get(&payment)?.get(&bill).copied()
    }

    /// Those made by hand of `payment` with other bills than `bill`.
    fn by_hand_beside(
        &self,
        payment: TransactionId,
        bill: BillId,
    ) -> impl Iterator<Item = (&BillPaymentRecord, SaidBy)> {
        let of = self.of_payment.get(&payment).into_iter().flatten();
        let others = of.filter(move |(other, _)| **other != bill);
        others.filter_map(|(_, link)| Some((link, person(link)?)))
    }

    fn of_bill(&self, bill: BillId) -> Vec<BillPaymentRecord> {
        let payments = self.of_bill.get(&bill).into_iter().flatten();
        let links = payments.filter_map(|payment| self.get(*payment, bill));
        links.collect()
    }

    /// Those of `payment` with bills of `item`.
    fn with_item(&self, payment: TransactionId, item: PlannedItemId) -> Vec<BillPaymentRecord> {
        let day = |on| BillId { item, on };
        let of = self.of_payment.get(&payment);
        let of = of.map(|of| of.range(day(Date::MIN)..=day(Date::MAX)));
        of.into_iter().flatten().map(|(_, link)| *link).collect()
    }
}

/// What a request wrote, for its audit entry.
#[derive(Default)]
pub(super) struct Written {
    linked: Vec<String>,
    unlinked: Vec<String>,
    refused: Vec<String>,
    allowed: Vec<String>,
    unsettled: Vec<String>,
    answers_before: Vec<String>,
    answers_after: Vec<String>,
}

impl Written {
    pub(super) fn is_empty(&self) -> bool {
        let Self {
            linked,
            unlinked,
            refused,
            allowed,
            unsettled,
            answers_before,
            answers_after,
        } = self;
        let all = [
            linked,
            unlinked,
            refused,
            allowed,
            unsettled,
            answers_before,
            answers_after,
        ];
        all.iter().all(|some| some.is_empty())
    }

    pub(super) fn changes(self) -> AuditChanges {
        let mut changes = AuditChanges::new();
        for (field, some) in [("bill_links", self.linked), ("bill_refusals", self.refused)] {
            if !some.is_empty() {
                changes = changes.set(field, some.join(","));
            }
        }
        for (field, some) in [
            ("bill_links_removed", self.unlinked),
            ("bill_refusals_removed", self.allowed),
            ("settlement", self.unsettled),
        ] {
            if !some.is_empty() {
                changes = changes.unset(field, some.join(","));
            }
        }
        match (self.answers_before.join(","), self.answers_after.join(",")) {
            (before, after) if before.is_empty() && after.is_empty() => changes,
            (before, after) if before.is_empty() => changes.set("bill_answers", after),
            (before, after) if after.is_empty() => changes.unset("bill_answers", before),
            (before, after) => changes.change("bill_answers", before, after),
        }
    }
}

/// An answer to write, with what was said of its bill until now.
pub(super) struct NewAnswer<'a> {
    pub(super) asked: &'a BillAnswerInput,
    was: Option<BillSaid>,
}

/// Writes what one person or agent says of one item's bills.
pub(super) struct Writer<'a> {
    pub(super) tx: &'a mut StoreTx,
    item: PlannedItemId,
    speaker: Speaker,
    by: SaidBy,
    now: Timestamp,
    links: Links,
    /// The links that this request made, or made another amount.
    made: BTreeSet<(TransactionId, BillId)>,
    answers: BTreeMap<Date, BillAnswerRecord>,
    refusals: BTreeMap<TransactionId, BillRefusalRecord>,
    /// Those of the refusals that "still owed" made, each with the date it was said of.
    owed: BTreeMap<TransactionId, Date>,
    /// The months of the item that are settled.
    settlements: Vec<SettlementRecord>,
    pub(super) written: Written,
}

impl<'a> Writer<'a> {
    pub(super) async fn new(
        tx: &'a mut StoreTx,
        item: PlannedItemId,
        speaker: Speaker,
        now: Timestamp,
        records: BillRecords,
    ) -> Result<Self, LedgerError> {
        let owed = tx.owed_refusals(item).await?;
        let settlements = tx.settlements_of_item(item).await?;
        let mut links = Links::default();
        for link in records.payments {
            links.put(link);
        }
        let answers = records.answers.into_iter();
        let refusals = records.refusals.into_iter();
        Ok(Self {
            tx,
            item,
            speaker,
            by: speaker.said_by(),
            now,
            links,
            made: BTreeSet::new(),
            answers: answers.map(|one| (one.answer.bill.on, one)).collect(),
            refusals: refusals.map(|one| (one.transaction, one)).collect(),
            owed,
            settlements,
            written: Written::default(),
        })
    }

    fn may_change(&self, word: SaidBy) -> bool {
        self.speaker.may_change(word)
    }

    fn stand_above(&self, word: SaidBy, about: About) -> Result<(), LedgerError> {
        self.speaker.stand_above(word, about)
    }

    /// The links that count for `bill`, each with what it pays, as this request leaves them so far.
    /// `bill` is as it was read last.
    fn paying(&self, bill: &Bill) -> Vec<(BillPaymentRecord, i64)> {
        let links = self.links.of_bill(bill.id).into_iter();
        let links = links.filter_map(|link| {
            let payment = link.transaction;
            if self.made.contains(&(payment, bill.id)) {
                return Some((link, link.amount_minor));
            }
            // coffer's own goes as the payments are matched.
            if person(&link).is_none() && self.refusals.contains_key(&payment) {
                return None;
            }
            let mut counted = bill.payments.iter();
            let counted = counted.find(|one| one.transaction == payment)?;
            Some((link, counted.amount_minor))
        });
        links.collect()
    }

    /// Makes `link` theirs, and changes nothing else of it.
    async fn take_over(&mut self, link: BillPaymentRecord) -> Result<(), LedgerError> {
        let record = BillPaymentRecord {
            made_by: LinkMadeBy::Person(self.by),
            created_at: self.now,
            ..link
        };
        self.tx.put_bill_payment(&record).await?;
        self.links.put(record);
        let (on, paid) = (record.bill.on, record.amount_minor);
        let text = format!("{} {on} {paid}", record.transaction);
        self.written.linked.push(text);
        Ok(())
    }

    /// Makes theirs the links `paying` a bill, which a member says were all of it. So no agent takes
    /// one off, moves it or makes it less, for whichever item, and coffer doesn't judge it again.
    /// Taking the answer back takes them back, and coffer matches the payments anew.
    async fn vouch_for_links(
        &mut self,
        paying: &[(BillPaymentRecord, i64)],
    ) -> Result<(), LedgerError> {
        if !self.speaker.is_member() {
            return Ok(());
        }
        for (link, _) in paying {
            if person(link).is_none_or(|by| self.speaker.takes_over(by)) {
                self.take_over(*link).await?;
            }
        }
        Ok(())
    }

    /// Makes theirs what agents refused of the payments that could pay the bill of `on`, which a
    /// member says is still owed: else an agent that took its refusal back would close it. They go
    /// with the answer. A payment from before the bill could be paid says nothing of it.
    async fn vouch_for_refusals(&mut self, on: Date) -> Result<(), LedgerError> {
        let refusals = self.refusals.values();
        let agents = refusals.filter(|one| self.speaker.takes_over(one.by));
        let agents: Vec<TransactionId> = agents.map(|one| one.transaction).collect();
        if agents.is_empty() {
            return Ok(());
        }
        let first = on.saturating_sub(Span::new().days(EARLY_DAYS));
        let paid = self.tx.payments_that_count_or_not(&agents).await?;
        let paid = paid.rows.iter().filter(|row| row.posted_on >= first);
        for row in paid {
            self.put_refusal(row.transaction, Some(on)).await?;
        }
        Ok(())
    }

    pub(super) fn bill(&self, on: Date) -> BillId {
        BillId {
            item: self.item,
            on,
        }
    }

    async fn unlink(&mut self, link: &BillPaymentRecord) -> Result<(), LedgerError> {
        self.tx
            .delete_bill_payment(link.transaction, link.bill)
            .await?;
        self.links.remove(link.transaction, link.bill);
        self.made.remove(&(link.transaction, link.bill));
        let on = link.bill.on;
        let mut text = format!("{} {on} {}", link.transaction, link.amount_minor);
        // coffer's link of the payment can be with another item's bill.
        if link.bill.item != self.item {
            text = format!("{text} {}", link.bill.item);
        }
        self.written.unlinked.push(text);
        Ok(())
    }

    /// Takes back that `payment` isn't the item's, if somebody said so.
    async fn allow(&mut self, payment: TransactionId) -> Result<(), LedgerError> {
        let Some(refusal) = self.refusals.get(&payment) else {
            return Ok(());
        };
        self.stand_above(refusal.by, About::Payment(payment))?;
        self.tx.delete_bill_refusal(payment, self.item).await?;
        self.refusals.remove(&payment);
        self.owed.remove(&payment);
        self.written.allowed.push(payment.to_string());
        Ok(())
    }

    /// Writes that `payment` isn't the item's, in the place of who said so before: of itself, or
    /// because the bill of `owed_on` is still owed.
    async fn put_refusal(
        &mut self,
        payment: TransactionId,
        owed_on: Option<Date>,
    ) -> Result<(), LedgerError> {
        let refusal = BillRefusalRecord {
            transaction: payment,
            item: self.item,
            by: self.by,
            at: self.now,
        };
        // It takes away the date that the refusal had.
        self.tx.put_bill_refusal(&refusal).await?;
        self.refusals.insert(payment, refusal);
        self.owed.remove(&payment);
        if let Some(on) = owed_on {
            self.tx
                .set_owed_refusal(payment, self.item, Some(on))
                .await?;
            self.owed.insert(payment, on);
        }
        self.written.refused.push(payment.to_string());
        Ok(())
    }

    /// Says that `payment` isn't the item's: of itself, or because the bill of `owed_on` is still
    /// owed. It takes off the links of the two. coffer's own goes as the payments are matched.
    async fn refuse(
        &mut self,
        payment: TransactionId,
        owed_on: Option<Date>,
    ) -> Result<(), LedgerError> {
        let mut links = self.links.with_item(payment, self.item);
        links.retain(|link| person(link).is_some());
        for by in links.iter().filter_map(person) {
            self.stand_above(by, About::Payment(payment))?;
        }
        for link in &links {
            self.unlink(link).await?;
        }
        let had = self.refusals.get(&payment).copied();
        if let Some(had) = had {
            let already_said = !self.may_change(had.by) || had.by.weight() == self.by.weight();
            if already_said {
                // Said by itself now, so it no longer goes with the word on one bill.
                let was_owed = owed_on.is_none() && self.owed.contains_key(&payment);
                if was_owed && self.may_change(had.by) {
                    self.tx.set_owed_refusal(payment, self.item, None).await?;
                    self.owed.remove(&payment);
                    self.written.refused.push(payment.to_string());
                }
                return Ok(());
            }
        } else {
            match self.tx.get_transaction(payment).await {
                Ok(_) => {}
                Err(StoreError::NotFound) => return Err(LedgerError::Invalid(NO_PAYMENT)),
                Err(error) => return Err(error.into()),
            }
        }
        self.put_refusal(payment, owed_on).await
    }

    async fn delete_answer(&mut self, on: Date) -> Result<(), LedgerError> {
        if let Some(had) = self.answers.get(&on) {
            self.stand_above(had.by, About::Bill(on))?;
            let text = format!("{} {on}", had.answer.said.as_str());
            self.tx.delete_bill_answer(self.bill(on)).await?;
            self.answers.remove(&on);
            self.written.answers_before.push(text);
        }
        Ok(())
    }

    /// Takes back that the month of `on` is settled, since a bill of it is still owed: what is
    /// settled is held for nothing. The answers it gave of the month's other bills stay.
    async fn unsettle(&mut self, on: Date) -> Result<(), LedgerError> {
        let month = CalendarMonth::of(on).map_err(|_| LedgerError::Invalid(NO_BILL))?;
        let settled = self.settlements.iter().position(|one| one.month == month);
        let Some(at) = settled else {
            return Ok(());
        };
        self.stand_above(self.settlements[at].by(), About::Month(month))?;
        let settled = self.settlements.remove(at);
        self.tx.end_settlement(self.item, month).await?;
        let text = format!("{month} {}", settled.kind.as_str());
        self.written.unsettled.push(text);
        Ok(())
    }

    /// Makes room on `bill` for `amount_minor` of `payment`, linked by hand. coffer's own links give
    /// way as far as the bill would be paid more than it asks, the smaller ones first, and their
    /// payments are matched again. One payment pays an approximate bill, so there all of them do.
    async fn make_room(
        &mut self,
        bill: &Bill,
        payment: TransactionId,
        amount_minor: i64,
    ) -> Result<(), LedgerError> {
        let mut paying = self.paying(bill);
        paying.retain(|(link, _)| link.transaction != payment);
        let (by_hand, mut coffers): (Vec<_>, Vec<_>) = paying
            .into_iter()
            .partition(|(link, _)| person(link).is_some());
        let asked = bill.amount.minor_units;
        let of_others = by_hand.iter().map(|(_, pays)| pays);
        let left = of_others.fold(asked, |left, pays| left.saturating_sub(*pays));
        let mut room = left.saturating_sub(amount_minor);
        if !by_hand.is_empty() && (room < 0 || bill.is_approximate) {
            let by_hand: Vec<_> = by_hand.into_iter().map(|(link, _)| link).collect();
            for link in &by_hand {
                if let Some(by) = person(link) {
                    self.stand_above(by, About::Payment(link.transaction))?;
                }
            }
            let left = if bill.is_approximate { 0 } else { left };
            return Err(paid_by_others(bill.id.on, left, &by_hand));
        }
        coffers.sort_by_key(|(link, pays)| (Reverse(*pays), link.transaction));
        for (link, pays) in coffers {
            if pays <= room && !bill.is_approximate {
                room -= pays;
            } else {
                self.unlink(&link).await?;
            }
        }
        Ok(())
    }

    /// Links `paid` to the `bill` that `one` names.
    async fn link(
        &mut self,
        one: &BillPaidByInput,
        bill: &Bill,
        paid: &PaymentRow,
    ) -> Result<(), LedgerError> {
        if paid.amount.currency != bill.amount.currency {
            return Err(LedgerError::Invalid(OTHER_CURRENCY));
        }
        let payment = About::Payment(one.transaction);
        let had = self.links.get(one.transaction, bill.id);
        let mut had_by_hand = 0;
        if let Some(link) = had
            && let Some(by) = person(&link)
        {
            had_by_hand = link.amount_minor;
            if one.minor_units.is_none_or(|sent| sent == had_by_hand) {
                if self.speaker.takes_over(by) {
                    self.take_over(link).await?;
                }
                return Ok(());
            }
            self.stand_above(by, payment)?;
        }
        self.allow(one.transaction).await?;

        let by_hand = self.links.by_hand.get(&one.transaction);
        let of_others = by_hand.map_or(0, |all| all - had_by_hand);
        let rest = paid.amount.minor_units.saturating_sub(of_others);
        let amount_minor = one.minor_units.unwrap_or(rest);
        if amount_minor > paid.amount.minor_units {
            return Err(LedgerError::Invalid(MORE_THAN_PAID));
        }
        if amount_minor > rest || rest <= 0 {
            let mut others = Vec::new();
            for (link, by) in self.links.by_hand_beside(one.transaction, bill.id) {
                self.stand_above(by, payment)?;
                others.push(link.bill);
            }
            return Err(taken(one.transaction, rest, &others));
        }
        self.make_room(bill, one.transaction, amount_minor).await?;
        // The payment says otherwise. That it is still owed, or all of it, holds beside a payment.
        let said = self.answers.get(&bill.id.on).map(|had| had.answer.said);
        if matches!(said, Some(BillSaid::Skipped | BillSaid::PaidAnotherWay)) {
            self.delete_answer(bill.id.on).await?;
        }
        let coffers = self.links.coffers.get(&one.transaction).cloned();
        for of in coffers.unwrap_or_default() {
            if let Some(link) = self.links.get(one.transaction, of) {
                self.unlink(&link).await?;
            }
        }
        let record = BillPaymentRecord {
            transaction: one.transaction,
            bill: bill.id,
            amount_minor,
            made_by: LinkMadeBy::Person(self.by),
            // Confirming what coffer linked opens nothing. A new one of an approximate bill closes
            // it, which the store sees to.
            closes: had.is_some_and(|had| had.closes && had.amount_minor == amount_minor),
            created_at: self.now,
        };
        self.tx.put_bill_payment(&record).await?;
        self.links.put(record);
        self.made.insert((record.transaction, record.bill));
        let on = bill.id.on;
        let text = format!("{} {on} {amount_minor}", one.transaction);
        self.written.linked.push(text);
        Ok(())
    }

    /// Writes the links and refusals of `asked`.
    pub(super) async fn write_payments(
        &mut self,
        asked: &BillAnswersInput,
        stored: &StoredBills,
        today: Date,
    ) -> Result<(), LedgerError> {
        for payment in &asked.may_pay_again {
            self.allow(*payment).await?;
        }
        for payment in &asked.not_paid_by {
            self.refuse(*payment, None).await?;
        }
        if asked.paid_by.is_empty() {
            return Ok(());
        }
        let ids: BTreeSet<_> = asked.paid_by.iter().map(|one| one.transaction).collect();
        let ids: Vec<TransactionId> = ids.into_iter().collect();
        for link in self.tx.bill_payments_of(&ids).await? {
            self.links.put(link);
        }
        let scope = BillPaymentScope::These(&ids);
        let rows = self.tx.payments_for_bills(scope).await?.rows.into_iter();
        let rows = rows.filter(|row| row.posted_on <= today);
        let rows: BTreeMap<_, _> = rows.map(|row| (row.transaction, row)).collect();
        for one in &asked.paid_by {
            let bill = stored.bills.get(self.bill(one.due_on));
            let bill = bill.ok_or(LedgerError::Invalid(NO_BILL))?;
            let paid = rows.get(&one.transaction);
            let paid = paid.ok_or(LedgerError::Invalid(NOT_A_PAYMENT))?;
            self.link(one, bill, paid).await?;
        }
        Ok(())
    }

    /// Those of `asked` that say something new, once what they replace is gone. One a member says
    /// after an agent becomes the member's, with what "still owed" said of payments.
    pub(super) async fn clear_answers<'b>(
        &mut self,
        asked: &'b [BillAnswerInput],
    ) -> Result<Vec<NewAnswer<'b>>, LedgerError> {
        let mut new = Vec::new();
        for one in asked {
            let on = one.due_on;
            let had = self.answers.get(&on).copied();
            let was = had.map(|had| had.answer.said);
            let answer = NewAnswer { asked: one, was };
            if let Some(same) = had.filter(|_| was == Some(one.said)) {
                if self.speaker.takes_over(same.by) {
                    self.put_answer(one).await?;
                }
                if one.said == BillSaid::StillOwed {
                    for refusal in self.refused_as_owed(on) {
                        if self.speaker.takes_over(refusal.by) {
                            self.put_refusal(refusal.transaction, Some(on)).await?;
                        }
                    }
                }
                // A payment may have closed it since, or another may be a part of all of it.
                if matches!(one.said, BillSaid::StillOwed | BillSaid::PaidInFull) {
                    new.push(answer);
                }
                continue;
            }
            self.delete_answer(on).await?;
            if was == Some(BillSaid::StillOwed) {
                self.allow_owed(on).await?;
            }
            new.push(answer);
        }
        Ok(new)
    }

    /// What "still owed", said of the bill of `on`, said of payments.
    fn refused_as_owed(&self, on: Date) -> Vec<BillRefusalRecord> {
        let owed = self.owed.iter().filter(|(_, of)| **of == on);
        owed.filter_map(|(payment, _)| self.refusals.get(payment).copied())
            .collect()
    }

    /// Takes that back, but for what a member said and an agent can't change.
    async fn allow_owed(&mut self, on: Date) -> Result<(), LedgerError> {
        for refusal in self.refused_as_owed(on) {
            if self.may_change(refusal.by) {
                self.allow(refusal.transaction).await?;
            }
        }
        Ok(())
    }

    /// Refuses to say that the payments of the bill of `on` aren't the item's while they pay other
    /// bills of it: those would open without a word.
    fn pay_no_other(
        &self,
        on: Date,
        paying: &[(BillPaymentRecord, i64)],
    ) -> Result<(), LedgerError> {
        let payments = paying.iter().map(|(link, _)| link.transaction);
        let links = payments.flat_map(|payment| self.links.with_item(payment, self.item));
        let links: Vec<BillPaymentRecord> = links.collect();
        let dates = links.iter().map(|link| link.bill.on);
        let dates: BTreeSet<Date> = dates.filter(|other| *other != on).collect();
        if dates.is_empty() {
            return Ok(());
        }
        // Whoever can't change the links is told that, as taking them back is no way out for them.
        for link in &links {
            if let Some(by) = person(link) {
                self.stand_above(by, About::Payment(link.transaction))?;
            }
        }
        let dates = a_few(dates.iter());
        Err(LedgerError::PaysOtherBills { on, dates })
    }

    async fn put_answer(&mut self, one: &BillAnswerInput) -> Result<(), LedgerError> {
        let (on, said) = (one.due_on, one.said);
        let bill = self.bill(on);
        let record = BillAnswerRecord {
            answer: BillAnswer { bill, said },
            by: self.by,
            at: self.now,
        };
        self.tx.put_bill_answer(&record).await?;
        let had = self.answers.insert(on, record);
        let text = |said: BillSaid| format!("{} {on}", said.as_str());
        let had = had.map(|had| text(had.answer.said));
        self.written.answers_before.extend(had);
        self.written.answers_after.push(text(said));
        Ok(())
    }

    /// Answers for `bill`, against what this request's own payments leave of it. `bill` was read
    /// after those were written if the answer is "paid another way", which asks for its candidates.
    pub(super) async fn answer(
        &mut self,
        NewAnswer { asked, was }: NewAnswer<'_>,
        bill: &Bill,
    ) -> Result<(), LedgerError> {
        let on = asked.due_on;
        let paying = self.paying(bill);
        let paid = paying.iter().map(|(_, pays)| pays);
        let paid = paid.fold(0_i64, |all, pays| all.saturating_add(*pays));
        let is_whole = bill.is_approximate || paying.iter().any(|(link, _)| link.closes);
        let is_paid = paid > 0 && (is_whole || paid >= bill.amount.minor_units);
        let already_said = self.answers.contains_key(&on);
        match asked.said {
            BillSaid::StillOwed => {
                self.unsettle(on).await?;
                // What was all of it closed the bill until this very answer.
                if is_paid || paid > 0 && was == Some(BillSaid::PaidInFull) {
                    self.pay_no_other(on, &paying)?;
                    for (link, _) in &paying {
                        self.refuse(link.transaction, Some(on)).await?;
                    }
                }
                self.vouch_for_refusals(on).await?;
            }
            // Said again: only the links can be new.
            BillSaid::PaidInFull if already_said => return self.vouch_for_links(&paying).await,
            _ if is_paid => return Err(paid_already(on)),
            BillSaid::PaidInFull if paid <= 0 => return Err(nothing_paid(on)),
            BillSaid::PaidAnotherWay if !bill.may_be_paid_by.shown.is_empty() => {
                let shown = bill.may_be_paid_by.shown.iter();
                return Err(LedgerError::MayHavePaid {
                    on,
                    payments: shown.map(|one| one.transaction).collect(),
                });
            }
            BillSaid::PaidInFull | BillSaid::PaidAnotherWay | BillSaid::Skipped => {}
        }
        if already_said {
            return Ok(());
        }
        if asked.said == BillSaid::PaidInFull {
            self.vouch_for_links(&paying).await?;
        }
        self.put_answer(asked).await
    }

    /// Takes back what was said of the bill of `on`: its answer, the links somebody made to it, and
    /// what "still owed" said of payments. An agent takes back what agents said, and is refused only
    /// when all of it is a member's.
    pub(super) async fn take_back(&mut self, on: Date) -> Result<(), LedgerError> {
        let links = self.links.of_bill(self.bill(on));
        let refused = self.refused_as_owed(on);
        let answer = self.answers.get(&on).map(|one| one.by);

        let words = links.iter().filter_map(person).chain(answer);
        let words: Vec<SaidBy> = words.chain(refused.iter().map(|one| one.by)).collect();
        if let Some(first) = words.first()
            && !words.iter().any(|by| self.may_change(*by))
        {
            return self.stand_above(*first, About::Bill(on));
        }
        for link in &links {
            if person(link).is_some_and(|by| self.may_change(by)) {
                self.unlink(link).await?;
            }
        }
        self.allow_owed(on).await?;
        if answer.is_some_and(|by| self.may_change(by)) {
            self.delete_answer(on).await?;
        }
        Ok(())
    }
}
