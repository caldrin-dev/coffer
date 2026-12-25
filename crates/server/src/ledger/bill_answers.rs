//! Saying what became of a planned item's bills, and taking it back (bill matching design §6): this
//! payment paid it, this one isn't its own, that was all of it, it was paid another way, it was
//! skipped, it is still owed.
//!
//! An agent may say all that a member may, but never changes a member's own link, answer or
//! refusal. Every write is decided on the bills as they stand under the write lock, has coffer match
//! the payments again, and answers with the bills as they stand then, all in one transaction.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{Bill, BillAnswer, BillId, BillSaid, BillState, Bills};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::plan::CalendarMonth;
use coffer_store::{
    BillAnswerRecord, BillPaymentRecord, BillPaymentScope, BillRecords, BillRefusalRecord,
    LinkMadeBy, PaymentRow, SaidBy, StoreError, StoreTx,
};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::Deserialize;
use utoipa::ToSchema;

use super::bill_names::month_of;
use super::bills::{ItemBillsView, item_as_shown};
use super::{Ledger, LedgerError, audit};
use crate::bills::stored::StoredBills;
use crate::http::problem::ProblemCode;

/// The most that one request says.
const MOST: usize = 500;

const HOW_MANY: &str = "say 1 to 500 things of the item's bills";
const NEEDS_REVISION: &str = "an agent sends the `revision` of the item it decided on: read the \
     item's bills, decide, and send the revision they have";
const TWICE: &str = "a date is answered twice, or a payment is named twice";
const CONTRADICTS: &str = "a payment is said both to be the item's and not to be";
const OWED_AND_PAID: &str = "a bill is said to be still owed and given a payment: send one of them";
const NOT_ABOVE_0: &str = "`minor_units` must be above 0: it is what the payment paid of the bill";
const NO_BILL: &str = "the item has no bill on that date: list its bills to see those there are";
const NO_PAYMENT: &str = "there is no transaction of one of these ids";
const NOT_A_PAYMENT: &str = "one of the transactions can't pay a bill: it isn't there, no money \
     left with it, it is pending, was withdrawn by its bank, is a transfer, is on an account left \
     out of the household's money, or its day is still to come";
const OTHER_CURRENCY: &str = "the payment is in another currency than the bill";
const MORE_THAN_PAID: &str = "a payment can't pay more of a bill than it is";
const TAKEN: &str = "what somebody said this payment paid of other bills leaves less of it than \
     that: take that back first, or send a smaller `minor_units`";
const CHANGED: &str = "the bills of this item changed since the revision you sent: read them \
     again, decide again, and send the revision they have then";
const NOTHING_PAID: &str = "no payment counts for this bill, so nothing can have been all of it: \
     name the payment in `paid_by`, or say `paid_another_way` or `skipped`";
const PAID: &str = "payments already paid this bill: if they aren't its own, say so in \
     `not_paid_by` first, and if it is owed again, say `still_owed`";
const UNREADABLE: &str = "something stored of this item can't be read, so nobody can say what \
     became of its bills: tell whoever runs the server";
const MEMBER_SAID: &str = "a member said something else of this bill or payment themselves, and an \
     agent can't change or take back that: tell the member";

/// A payment that paid a bill.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BillPaidByInput {
    /// The date of the bill it paid.
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    pub transaction: TransactionId,
    /// How much of the bill it paid, in minor units of the payment's currency. Left out, all of the
    /// payment that nobody linked to another bill.
    pub minor_units: Option<i64>,
}

/// What became of a bill.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BillAnswerInput {
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    /// `paid_in_full`: what was paid of it was all of it. `paid_another_way`: it was paid where
    /// coffer can't see. `skipped`: it won't be paid. `still_owed`: it is owed whatever coffer
    /// thinks, so the payments that closed it aren't its own.
    pub said: BillSaid,
}

/// What is said of one item's bills.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BillAnswersInput {
    /// The item's `revision` this was decided on. An agent has to send it.
    pub revision: Option<String>,
    /// The payments that paid bills. One payment may pay several, each a part of it.
    #[serde(default)]
    pub paid_by: Vec<BillPaidByInput>,
    /// The payments that aren't this item's, whatever the date. coffer never links or offers them
    /// for it again.
    #[serde(default)]
    pub not_paid_by: Vec<TransactionId>,
    /// The payments that somebody said aren't this item's and that may be after all.
    #[serde(default)]
    pub may_pay_again: Vec<TransactionId>,
    /// At most one for each date.
    #[serde(default)]
    pub answers: Vec<BillAnswerInput>,
}

/// Checks what nothing stored decides.
fn check(asked: &BillAnswersInput, is_agent: bool) -> Result<(), LedgerError> {
    let invalid = |why| Err(LedgerError::Invalid(why));
    let said = asked.paid_by.len() + asked.not_paid_by.len();
    let said = said + asked.may_pay_again.len() + asked.answers.len();
    if !(1..=MOST).contains(&said) {
        return invalid(HOW_MANY);
    }
    if is_agent && asked.revision.is_none() {
        return invalid(NEEDS_REVISION);
    }
    if asked
        .paid_by
        .iter()
        .any(|one| one.minor_units.is_some_and(|paid| paid <= 0))
    {
        return invalid(NOT_ABOVE_0);
    }
    let links = asked
        .paid_by
        .iter()
        .map(|one| (one.due_on, one.transaction));
    let links: BTreeSet<_> = links.collect();
    let refused: BTreeSet<_> = asked.not_paid_by.iter().collect();
    let allowed: BTreeSet<_> = asked.may_pay_again.iter().collect();
    let answered: BTreeSet<_> = asked.answers.iter().map(|one| one.due_on).collect();
    let told = links.len() + refused.len() + allowed.len() + answered.len();
    if told != said {
        return invalid(TWICE);
    }
    let is_linked = |payment: &TransactionId| links.iter().any(|(_, linked)| linked == payment);
    if !refused.is_disjoint(&allowed) || refused.iter().any(|one| is_linked(one)) {
        return invalid(CONTRADICTS);
    }
    let owed = asked
        .answers
        .iter()
        .filter(|one| one.said == BillSaid::StillOwed);
    let owed: BTreeSet<Date> = owed.map(|one| one.due_on).collect();
    if links.iter().any(|(on, _)| owed.contains(on)) {
        return invalid(OWED_AND_PAID);
    }
    Ok(())
}

fn conflict(why: &'static str) -> LedgerError {
    LedgerError::Conflict(ProblemCode::Conflict, why)
}

/// Who made a link, unless coffer did.
fn person(link: &BillPaymentRecord) -> Option<SaidBy> {
    match link.made_by {
        LinkMadeBy::Person(by) => Some(by),
        LinkMadeBy::Name | LinkMadeBy::Exact => None,
    }
}

/// What a request wrote, for its audit entry.
#[derive(Default)]
struct Written {
    linked: Vec<String>,
    unlinked: Vec<String>,
    refused: Vec<String>,
    allowed: Vec<String>,
    answers_before: Vec<String>,
    answers_after: Vec<String>,
}

impl Written {
    fn is_empty(&self) -> bool {
        let Self {
            linked,
            unlinked,
            refused,
            allowed,
            answers_before,
            answers_after,
        } = self;
        let all = [
            linked,
            unlinked,
            refused,
            allowed,
            answers_before,
            answers_after,
        ];
        all.iter().all(|some| some.is_empty())
    }

    fn changes(self) -> AuditChanges {
        let mut changes = AuditChanges::new();
        for (field, some) in [("bill_links", self.linked), ("bill_refusals", self.refused)] {
            if !some.is_empty() {
                changes = changes.set(field, some.join(","));
            }
        }
        for (field, some) in [
            ("bill_links_removed", self.unlinked),
            ("bill_refusals_removed", self.allowed),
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

/// Writes what one person or agent says of one item's bills.
struct Writer<'a> {
    tx: &'a mut StoreTx,
    item: PlannedItemId,
    by: SaidBy,
    now: Timestamp,
    /// The links that a person or an agent made to the item's bills, as they stand.
    links: Vec<BillPaymentRecord>,
    answers: BTreeMap<Date, BillAnswerRecord>,
    refusals: BTreeMap<TransactionId, BillRefusalRecord>,
    /// Those of the refusals that "still owed" made, each with the date it was said of.
    owed: BTreeMap<TransactionId, Date>,
    written: Written,
}

impl<'a> Writer<'a> {
    async fn new(
        tx: &'a mut StoreTx,
        item: PlannedItemId,
        by: SaidBy,
        now: Timestamp,
        records: BillRecords,
    ) -> Result<Self, LedgerError> {
        let owed = tx.owed_refusals(item).await?;
        let links = records.payments.into_iter();
        let answers = records.answers.into_iter();
        let refusals = records.refusals.into_iter();
        Ok(Self {
            tx,
            item,
            by,
            now,
            links: links.filter(|one| person(one).is_some()).collect(),
            answers: answers.map(|one| (one.answer.bill.on, one)).collect(),
            refusals: refusals.map(|one| (one.transaction, one)).collect(),
            owed,
            written: Written::default(),
        })
    }

    fn may_change(&self, word: SaidBy) -> bool {
        self.by.weight() >= word.weight()
    }

    /// Refuses an agent what would change a member's `word`.
    fn stand_above(&self, word: SaidBy) -> Result<(), LedgerError> {
        if self.may_change(word) {
            Ok(())
        } else {
            let code = ProblemCode::AnsweredByMember;
            Err(LedgerError::Conflict(code, MEMBER_SAID))
        }
    }

    fn bill(&self, on: Date) -> BillId {
        BillId {
            item: self.item,
            on,
        }
    }

    async fn unlink(&mut self, link: &BillPaymentRecord) -> Result<(), LedgerError> {
        self.tx
            .delete_bill_payment(link.transaction, link.bill)
            .await?;
        let is_it =
            |one: &BillPaymentRecord| (one.transaction, one.bill) == (link.transaction, link.bill);
        self.links.retain(|one| !is_it(one));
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
        self.stand_above(refusal.by)?;
        self.tx.delete_bill_refusal(payment, self.item).await?;
        self.refusals.remove(&payment);
        self.owed.remove(&payment);
        self.written.allowed.push(payment.to_string());
        Ok(())
    }

    /// Says that `payment` isn't the item's: of itself, or because the bill of `owed_on` is still
    /// owed. It takes off the links of the two. coffer's own goes as the payments are matched.
    async fn refuse(
        &mut self,
        payment: TransactionId,
        owed_on: Option<Date>,
    ) -> Result<(), LedgerError> {
        let links = self.links.iter().filter(|one| one.transaction == payment);
        let links: Vec<BillPaymentRecord> = links.copied().collect();
        for by in links.iter().filter_map(person) {
            self.stand_above(by)?;
        }
        for link in &links {
            self.unlink(link).await?;
        }
        let had = self.refusals.get(&payment).copied();
        if let Some(had) = had {
            let is_said = !self.may_change(had.by) || had.by.weight() == self.by.weight();
            if is_said {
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
        let refusal = BillRefusalRecord {
            transaction: payment,
            item: self.item,
            by: self.by,
            at: self.now,
        };
        self.tx.put_bill_refusal(&refusal).await?;
        self.refusals.insert(payment, refusal);
        if let Some(on) = owed_on {
            self.tx
                .set_owed_refusal(payment, self.item, Some(on))
                .await?;
            self.owed.insert(payment, on);
        }
        self.written.refused.push(payment.to_string());
        Ok(())
    }

    async fn delete_answer(&mut self, on: Date) -> Result<(), LedgerError> {
        if let Some(had) = self.answers.get(&on) {
            self.stand_above(had.by)?;
            let text = format!("{} {on}", had.answer.said.as_str());
            self.tx.delete_bill_answer(self.bill(on)).await?;
            self.answers.remove(&on);
            self.written.answers_before.push(text);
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
        let all = self.tx.bill_payments_of(&[one.transaction]).await?;
        let had = all.iter().find(|link| link.bill == bill.id);
        let had = had.and_then(|link| Some((link.amount_minor, person(link)?)));
        if let Some((amount, by)) = had
            && one.minor_units.is_none_or(|sent| sent == amount)
            && (!self.may_change(by) || by.weight() == self.by.weight())
        {
            return Ok(());
        }
        if let Some((_, by)) = had {
            self.stand_above(by)?;
        }
        self.allow(one.transaction).await?;

        let others = all.iter().filter(|link| link.bill != bill.id);
        let others: Vec<_> = others
            .filter_map(|link| Some((link.amount_minor, person(link)?)))
            .collect();
        let taken: i64 = others.iter().map(|(amount, _)| amount).sum();
        let rest = paid.amount.minor_units.saturating_sub(taken);
        let amount_minor = one.minor_units.or(had.map(|(amount, _)| amount));
        let amount_minor = amount_minor.unwrap_or(rest);
        if amount_minor > paid.amount.minor_units {
            return Err(LedgerError::Invalid(MORE_THAN_PAID));
        }
        if amount_minor > rest || rest <= 0 {
            for (_, by) in others {
                self.stand_above(by)?;
            }
            return Err(conflict(TAKEN));
        }
        // The payment says otherwise. That it is still owed, or all of it, holds beside a payment.
        let said = self.answers.get(&bill.id.on).map(|had| had.answer.said);
        if matches!(said, Some(BillSaid::Skipped | BillSaid::PaidAnotherWay)) {
            self.delete_answer(bill.id.on).await?;
        }
        for link in all.iter().filter(|link| person(link).is_none()) {
            self.unlink(link).await?;
        }
        let record = BillPaymentRecord {
            transaction: one.transaction,
            bill: bill.id,
            amount_minor,
            made_by: LinkMadeBy::Person(self.by),
            // One of an approximate bill closes it, which the store sees to.
            closes: false,
            created_at: self.now,
        };
        self.tx.put_bill_payment(&record).await?;
        self.links
            .retain(|one| (one.transaction, one.bill) != (record.transaction, record.bill));
        self.links.push(record);
        let on = bill.id.on;
        let text = format!("{} {on} {amount_minor}", one.transaction);
        self.written.linked.push(text);
        Ok(())
    }

    /// Writes the links and refusals of `asked`.
    async fn write_payments(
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
    /// after an agent becomes the member's.
    async fn clear_answers<'b>(
        &mut self,
        asked: &'b [BillAnswerInput],
    ) -> Result<Vec<&'b BillAnswerInput>, LedgerError> {
        let mut new = Vec::new();
        for one in asked {
            let had = self.answers.get(&one.due_on);
            let same = had.filter(|had| had.answer.said == one.said);
            if let Some(same) = same {
                if self.by.weight() > same.by.weight() {
                    self.put_answer(one).await?;
                }
                // A payment may have closed it since.
                if one.said == BillSaid::StillOwed {
                    new.push(one);
                }
                continue;
            }
            let was_owed = had.is_some_and(|had| had.answer.said == BillSaid::StillOwed);
            self.delete_answer(one.due_on).await?;
            if was_owed {
                self.allow_owed(one.due_on).await?;
            }
            new.push(one);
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

    /// Refuses to say that the payments of `bill` aren't the item's while they pay other bills of
    /// it: those would open without a word.
    async fn pays_no_other(&mut self, bill: &Bill) -> Result<(), LedgerError> {
        let on = bill.id.on;
        let payments: Vec<TransactionId> =
            bill.payments.iter().map(|link| link.transaction).collect();
        let links = self.tx.bill_payments_of(&payments).await?;
        let others = links
            .iter()
            .filter(|link| link.bill.item == self.item && link.bill.on != on);
        let dates: BTreeSet<Date> = others.map(|link| link.bill.on).collect();
        if dates.is_empty() {
            return Ok(());
        }
        // Whoever can't change the links is told that, as taking them back is no way out for them.
        for by in links.iter().filter_map(person) {
            self.stand_above(by)?;
        }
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

    /// Answers for `bill`, which stands as the payments alone leave it.
    async fn answer(&mut self, one: &BillAnswerInput, bill: &Bill) -> Result<(), LedgerError> {
        let is_paid = bill.state == BillState::Paid && !bill.payments.is_empty();
        match one.said {
            BillSaid::StillOwed if is_paid => {
                self.pays_no_other(bill).await?;
                for link in &bill.payments {
                    self.refuse(link.transaction, Some(one.due_on)).await?;
                }
            }
            BillSaid::StillOwed => {}
            _ if is_paid => return Err(conflict(PAID)),
            BillSaid::PaidInFull if bill.paid_minor <= 0 => {
                return Err(conflict(NOTHING_PAID));
            }
            BillSaid::PaidAnotherWay if !bill.may_be_paid_by.shown.is_empty() => {
                let shown = bill.may_be_paid_by.shown.iter();
                return Err(LedgerError::MayHavePaid {
                    on: one.due_on,
                    payments: shown.map(|one| one.transaction).collect(),
                });
            }
            BillSaid::PaidInFull | BillSaid::PaidAnotherWay | BillSaid::Skipped => {}
        }
        if self.answers.contains_key(&one.due_on) {
            return Ok(());
        }
        self.put_answer(one).await
    }

    /// Takes back what was said of the bill of `on`: its answer, the links somebody made to it, and
    /// what "still owed" said of payments. An agent takes back what agents said, and is refused only
    /// when all of it is a member's.
    async fn take_back(&mut self, on: Date) -> Result<(), LedgerError> {
        let links = self.links.iter().filter(|one| one.bill.on == on);
        let links: Vec<BillPaymentRecord> = links.copied().collect();
        let refused = self.refused_as_owed(on);
        let answer = self.answers.get(&on).map(|one| one.by);

        let words = links.iter().filter_map(person).chain(answer);
        let words: Vec<SaidBy> = words.chain(refused.iter().map(|one| one.by)).collect();
        if let Some(first) = words.first()
            && !words.iter().any(|by| self.may_change(*by))
        {
            return self.stand_above(*first);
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

/// Every bill there is, and what is stored of `item`'s.
async fn read(
    tx: &mut StoreTx,
    item: PlannedItemId,
    today: Date,
    month: CalendarMonth,
) -> Result<(StoredBills, BillRecords), LedgerError> {
    if !tx.bill_item_ids().await?.rows.contains(&item) {
        return Err(LedgerError::NotFound);
    }
    let stored = StoredBills::read(tx, today, month).await?;
    let of = stored.items().find(|bills| bills.item.id == item);
    let records = of.map(|bills| bills.records.clone());
    let records = records.ok_or(conflict(UNREADABLE))?;
    Ok((stored, records))
}

fn said_by(actor: &Actor) -> SaidBy {
    SaidBy {
        member: actor.member,
        agent: actor.agent(),
    }
}

impl Ledger {
    /// Says what became of `item`'s bills, all of `asked` or nothing, and has its payments matched
    /// again. What is said already writes nothing and stays whose it was, unless a member says
    /// themselves what an agent said.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it, whatever is sent;
    /// [`LedgerError::NotFound`] for an unknown item or a goal; [`LedgerError::Invalid`] for a date
    /// without a bill, a transaction that can't pay it, or an agent that sends no revision;
    /// [`LedgerError::Conflict`] when the bills aren't as the revision says any more, what is said
    /// doesn't fit what was paid, or an agent would change what a member said;
    /// [`LedgerError::MayHavePaid`] when a bill said to be paid another way may have been paid by
    /// payments nobody refused; storage failures.
    pub async fn answer_bills(
        &self,
        actor: &Actor,
        item: PlannedItemId,
        asked: &BillAnswersInput,
    ) -> Result<ItemBillsView, LedgerError> {
        self.authorize_plan_write(actor).await?;
        check(asked, actor.agent().is_some())?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let month = month_of(today)?;
        let (mut stored, records) = read(&mut tx, item, today, month).await?;
        let linked = asked.paid_by.iter().map(|one| one.due_on);
        let answered = asked.answers.iter().map(|one| one.due_on);
        let named: BTreeSet<Date> = linked.chain(answered).collect();
        let shown = item_as_shown(&stored, item, &named, None)?;
        let sent = asked.revision.as_ref();
        if sent.is_some_and(|sent| *sent != shown.plan_item.revision) {
            return Err(conflict(CHANGED));
        }

        let mut writer = Writer::new(&mut tx, item, said_by(actor), now, records).await?;
        writer.write_payments(asked, &stored, today).await?;
        let new = writer.clear_answers(&asked.answers).await?;
        let mut before = None;
        if !new.is_empty() {
            // An answer is held against the bill as the payments of this very request leave it.
            if !writer.written.is_empty() {
                let (first, now) = stored.again(writer.tx, month).await?;
                before = Some(first);
                stored = now;
            }
            for one in new {
                let bill = stored.bills.get(writer.bill(one.due_on));
                let bill = bill.ok_or(LedgerError::Invalid(NO_BILL))?;
                writer.answer(one, bill).await?;
            }
        }
        let written = writer.written;
        if written.is_empty() {
            return Ok(shown);
        }
        let action = "bills.answer";
        let changes = written.changes();
        audit(&mut tx, now, actor, action, "planned_item", item, changes).await?;
        matched(tx, item, &named, (stored, before), month).await
    }

    /// Takes back what was said of `item`'s bill of `on`, and has its payments matched again. With
    /// nothing said it writes nothing. The bill needn't be there any more. A settlement of its
    /// month stays, and taking that back later leaves what was said since.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] unless [`Self::authorize_plan_write`] allows it, whether or not the
    /// item exists; [`LedgerError::NotFound`] for an unknown item or a goal;
    /// [`LedgerError::Conflict`] for an agent when only a member said something; storage failures.
    pub async fn undo_bill_answer(
        &self,
        actor: &Actor,
        item: PlannedItemId,
        on: Date,
    ) -> Result<ItemBillsView, LedgerError> {
        self.authorize_plan_write(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let month = month_of(today)?;
        let (stored, records) = read(&mut tx, item, today, month).await?;
        let named = BTreeSet::from([on]);
        let mut writer = Writer::new(&mut tx, item, said_by(actor), now, records).await?;
        writer.take_back(on).await?;
        let written = writer.written;
        if written.is_empty() {
            return item_as_shown(&stored, item, &named, None);
        }
        let action = "bills.take_back";
        let changes = written.changes();
        audit(&mut tx, now, actor, action, "planned_item", item, changes).await?;
        matched(tx, item, &named, (stored, None), month).await
    }
}

/// Matches the payments again, and gives the item as it is once that is committed, with its bills
/// of the `named` dates and every bill that became something else. `stored` is the bills as they
/// were read last, and `before` as the request found them, unless that is the same.
async fn matched(
    mut tx: StoreTx,
    item: PlannedItemId,
    named: &BTreeSet<Date>,
    (stored, before): (StoredBills, Option<Bills>),
    month: CalendarMonth,
) -> Result<ItemBillsView, LedgerError> {
    tx.match_bills().await?;
    let (last, stored) = stored.again(&mut tx, month).await?;
    let before = before.unwrap_or(last);
    let shown = item_as_shown(&stored, item, named, Some(&before))?;
    tx.commit().await?;
    Ok(shown)
}
