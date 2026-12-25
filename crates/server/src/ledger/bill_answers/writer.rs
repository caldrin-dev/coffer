//! What one request writes of one item's bills, a word at a time. Whose word stands is asked of
//! [`Speaker`]: an agent never changes a member's link, answer or refusal, and a member changes any.
//! What a member says of a bill makes theirs what it rests on: the links of "that was all of it"
//! and the refusals behind "still owed".

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
use coffer_domain::bills::{Bill, BillAnswer, BillId, BillSaid, BillState, EARLY_DAYS};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_store::{
    BillAnswerRecord, BillPaymentRecord, BillPaymentScope, BillRecords, BillRefusalRecord,
    LinkMadeBy, PaymentRow, SaidBy, StoreError, StoreTx,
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
    let others = others.collect::<Vec<_>>().join(", ");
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

/// Who made a link, unless coffer did.
fn person(link: &BillPaymentRecord) -> Option<SaidBy> {
    match link.made_by {
        LinkMadeBy::Person(by) => Some(by),
        LinkMadeBy::Name | LinkMadeBy::Exact => None,
    }
}

/// What a request wrote, for its audit entry.
#[derive(Default)]
pub(super) struct Written {
    linked: Vec<String>,
    unlinked: Vec<String>,
    refused: Vec<String>,
    allowed: Vec<String>,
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
pub(super) struct Writer<'a> {
    pub(super) tx: &'a mut StoreTx,
    item: PlannedItemId,
    speaker: Speaker,
    by: SaidBy,
    now: Timestamp,
    /// The links that a person or an agent made to the item's bills, as they stand.
    links: Vec<BillPaymentRecord>,
    answers: BTreeMap<Date, BillAnswerRecord>,
    refusals: BTreeMap<TransactionId, BillRefusalRecord>,
    /// Those of the refusals that "still owed" made, each with the date it was said of.
    owed: BTreeMap<TransactionId, Date>,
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
        let links = records.payments.into_iter();
        let answers = records.answers.into_iter();
        let refusals = records.refusals.into_iter();
        Ok(Self {
            tx,
            item,
            speaker,
            by: speaker.said_by(),
            now,
            links: links.filter(|one| person(one).is_some()).collect(),
            answers: answers.map(|one| (one.answer.bill.on, one)).collect(),
            refusals: refusals.map(|one| (one.transaction, one)).collect(),
            owed,
            written: Written::default(),
        })
    }

    fn may_change(&self, word: SaidBy) -> bool {
        self.speaker.may_change(word)
    }

    fn stand_above(&self, word: SaidBy, about: About) -> Result<(), LedgerError> {
        self.speaker.stand_above(word, about)
    }

    /// Makes theirs the links that count on `bill`, whose payments a member says were all of it. So
    /// no agent takes one off, moves it or makes it less, for whichever item, and coffer doesn't
    /// judge it again. Taking the answer back takes them back, and coffer matches the payments anew.
    async fn vouch_for_links(&mut self, bill: &Bill) -> Result<(), LedgerError> {
        if !self.speaker.is_member() {
            return Ok(());
        }
        let payments: Vec<TransactionId> =
            bill.payments.iter().map(|link| link.transaction).collect();
        for link in self.tx.bill_payments_of(&payments).await? {
            let is_new = person(&link).is_none_or(|by| self.speaker.takes_over(by));
            if link.bill != bill.id || !is_new {
                continue;
            }
            let record = BillPaymentRecord {
                made_by: LinkMadeBy::Person(self.by),
                created_at: self.now,
                ..link
            };
            self.tx.put_bill_payment(&record).await?;
            let is_it = |one: &BillPaymentRecord| {
                (one.transaction, one.bill) == (record.transaction, record.bill)
            };
            self.links.retain(|one| !is_it(one));
            self.links.push(record);
            let (on, paid) = (record.bill.on, record.amount_minor);
            let text = format!("{} {on} {paid}", record.transaction);
            self.written.linked.push(text);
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
        let links = self.links.iter().filter(|one| one.transaction == payment);
        let links: Vec<BillPaymentRecord> = links.copied().collect();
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
            self.stand_above(by, payment)?;
        }
        self.allow(one.transaction).await?;

        let others = all.iter().filter(|link| link.bill != bill.id);
        let others: Vec<_> = others
            .filter_map(|link| Some((link, person(link)?)))
            .collect();
        let of_others: i64 = others.iter().map(|(link, _)| link.amount_minor).sum();
        let rest = paid.amount.minor_units.saturating_sub(of_others);
        let amount_minor = one.minor_units.or(had.map(|(amount, _)| amount));
        let amount_minor = amount_minor.unwrap_or(rest);
        if amount_minor > paid.amount.minor_units {
            return Err(LedgerError::Invalid(MORE_THAN_PAID));
        }
        if amount_minor > rest || rest <= 0 {
            for (_, by) in &others {
                self.stand_above(*by, payment)?;
            }
            let others: Vec<BillId> = others.iter().map(|(link, _)| link.bill).collect();
            return Err(taken(one.transaction, rest, &others));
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
    ) -> Result<Vec<&'b BillAnswerInput>, LedgerError> {
        let mut new = Vec::new();
        for one in asked {
            let on = one.due_on;
            let had = self.answers.get(&on);
            let same = had.filter(|had| had.answer.said == one.said);
            if let Some(same) = same {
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
                    new.push(one);
                }
                continue;
            }
            let was_owed = had.is_some_and(|had| had.answer.said == BillSaid::StillOwed);
            self.delete_answer(on).await?;
            if was_owed {
                self.allow_owed(on).await?;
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
        for link in &links {
            if let Some(by) = person(link) {
                self.stand_above(by, About::Payment(link.transaction))?;
            }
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
    pub(super) async fn answer(
        &mut self,
        one: &BillAnswerInput,
        bill: &Bill,
    ) -> Result<(), LedgerError> {
        let on = one.due_on;
        let is_paid = bill.state == BillState::Paid && !bill.payments.is_empty();
        let already_said = self.answers.contains_key(&on);
        match one.said {
            BillSaid::StillOwed => {
                if is_paid {
                    self.pays_no_other(bill).await?;
                    for link in &bill.payments {
                        self.refuse(link.transaction, Some(on)).await?;
                    }
                }
                self.vouch_for_refusals(on).await?;
            }
            // Said again: only the links can be new.
            BillSaid::PaidInFull if already_said => return self.vouch_for_links(bill).await,
            _ if is_paid => return Err(paid_already(on)),
            BillSaid::PaidInFull if bill.paid_minor <= 0 => return Err(nothing_paid(on)),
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
        if one.said == BillSaid::PaidInFull {
            self.vouch_for_links(bill).await?;
        }
        self.put_answer(one).await
    }

    /// Takes back what was said of the bill of `on`: its answer, the links somebody made to it, and
    /// what "still owed" said of payments. An agent takes back what agents said, and is refused only
    /// when all of it is a member's.
    pub(super) async fn take_back(&mut self, on: Date) -> Result<(), LedgerError> {
        let links = self.links.iter().filter(|one| one.bill.on == on);
        let links: Vec<BillPaymentRecord> = links.copied().collect();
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
