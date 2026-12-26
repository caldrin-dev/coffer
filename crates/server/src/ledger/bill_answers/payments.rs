//! What a request says of payments: which bills each paid, and which aren't the item's.
//!
//! No bill is paid twice: coffer's own links give way to one made by hand, and links by hand that
//! would pay a bill more than it asks together are refused.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{Bill, BillSaid, is_too_little};
use coffer_domain::ids::TransactionId;
use coffer_store::{
    BillPaymentRecord, BillPaymentScope, BillRefusalRecord, LinkMadeBy, PaymentRow, StoreError,
};
use jiff::civil::Date;

use super::links::person;
use super::outcome::SaidPaid;
use super::refused::{paid_by_others, taken};
use super::writer::Writer;
use super::{BillAnswersInput, BillPaidByInput, NO_BILL};
use crate::bills::stored::StoredBills;
use crate::bills::whose::About;
use crate::ledger::LedgerError;

const NO_PAYMENT: &str = "there is no transaction of one of these ids";
const NOT_A_PAYMENT: &str = "one of the transactions can't pay a bill: it isn't there, no money \
     left with it, it is pending, was withdrawn by its bank, is a transfer, is on an account left \
     out of the household's money, or its day is still to come";
const OTHER_CURRENCY: &str = "the payment is in another currency than the bill";
const MORE_THAN_PAID: &str = "`minor_units` is more than the whole payment";

impl Writer<'_> {
    /// Takes back that `payment` isn't the item's, if somebody said so.
    pub(super) async fn allow(&mut self, payment: TransactionId) -> Result<(), LedgerError> {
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
    pub(super) async fn put_refusal(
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
        self.links.refuse(payment, self.item);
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
    pub(super) async fn refuse(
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

    /// Whether `one` says of a link nothing but that it is so: one made by hand, or coffer's own
    /// that counts, and for the amount it has. Whoever says it makes it theirs, and no other link
    /// and no answer changes for it.
    fn confirms(&self, one: &BillPaidByInput) -> Option<BillPaymentRecord> {
        let bill = self.bill(one.due_on);
        let mut link = self.links.get(one.transaction, bill)?;
        let pays = self.links.pays(one.transaction, bill);
        // coffer's own is of the whole payment, and theirs for the part that counts.
        if person(&link).is_none() {
            link.amount_minor = pays?;
        }
        let is_same = one.minor_units.is_none_or(|sent| sent == link.amount_minor);
        let stands = person(&link).is_some() || pays == Some(link.amount_minor);
        (is_same && stands).then_some(link)
    }

    /// Whether the bill of `link`, coffer's own, is paid whole though only `rest` of its payment is
    /// left for it, as somebody said that the others of it paid another bill. `stored` is as the
    /// request found it, and what the request wrote since is of the item's own bills.
    fn is_paid_with(&self, link: &BillPaymentRecord, rest: i64, stored: &StoredBills) -> bool {
        let Some(bill) = stored.bills.get(link.bill) else {
            return false;
        };
        let (pays, beside) = if link.bill.item == self.item {
            let beside = self.links.paid_beside(link.transaction, link.bill);
            (self.links.pays(link.transaction, link.bill), beside)
        } else {
            let mut own = bill.payments.iter();
            let own = own.find(|one| one.transaction == link.transaction);
            let pays = own.map(|one| one.amount_minor);
            let beside = i128::from(bill.paid_minor) - i128::from(pays.unwrap_or(0));
            (pays, beside)
        };
        let asks = bill.amount.minor_units;
        let is_whole = beside + i128::from(rest) >= i128::from(asks);
        let is_closed = link.closes && !is_too_little(rest, asks);
        rest > 0 && pays.is_some() && (is_whole || is_closed)
    }

    /// Makes room on `bill` for `amount_minor` of `payment`, linked by hand. coffer's own links give
    /// way as far as the bill is paid whole without them, the smaller ones first, and their payments
    /// are matched again. One payment pays an approximate bill, so there all of them do.
    async fn make_room(
        &mut self,
        bill: &Bill,
        payment: TransactionId,
        amount_minor: i64,
    ) -> Result<(), LedgerError> {
        let by_hand = self.links.paid_by_hand_beside(payment, bill.id);
        let left = i128::from(bill.amount.minor_units) - by_hand.unwrap_or(0);
        let mut room = left - i128::from(amount_minor);
        if by_hand.is_some() && (room < 0 || bill.is_approximate) {
            let mut others = self.links.paying_by_hand(bill.id);
            others.retain(|link| link.transaction != payment);
            for link in &others {
                if let Some(by) = person(link) {
                    self.stand_above(by, About::Payment(link.transaction))?;
                }
            }
            let left = if bill.is_approximate { 0 } else { left };
            let others = others.iter().map(|link| link.transaction);
            return Err(paid_by_others(bill.id.on, left, others));
        }
        if bill.is_approximate {
            room = 0;
        }
        for link in self.links.giving_way(payment, bill.id, room) {
            self.unlink(&link).await?;
        }
        Ok(())
    }

    /// Links `paid` to the `bill` that `one` names, of those `stored` as the request found them.
    async fn link(
        &mut self,
        one: &BillPaidByInput,
        (bill, stored): (&Bill, &StoredBills),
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
            self.stand_above(by, payment)?;
        }
        self.allow(one.transaction).await?;

        let of_others = self.links.by_hand(one.transaction) - had_by_hand;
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
        // coffer's own of the payment stay on a bill that is paid whole with the rest of it.
        let rest = rest - amount_minor;
        for link in self.links.coffers(one.transaction) {
            if link.bill == bill.id || !self.is_paid_with(&link, rest, stored) {
                self.unlink(&link).await?;
            } else if link.bill.item == self.item {
                self.links.put(link, Some(rest.min(link.amount_minor)));
            }
        }
        // Said for what it pays now, it is the same payment, though the bank made it less since.
        let pays = self.links.pays(one.transaction, bill.id);
        let is_same =
            |had: BillPaymentRecord| had.amount_minor == amount_minor || pays == Some(amount_minor);
        let record = BillPaymentRecord {
            transaction: one.transaction,
            bill: bill.id,
            amount_minor,
            made_by: LinkMadeBy::Person(self.by),
            // A new one of an approximate bill closes it, which the store sees to.
            closes: had.is_some_and(|had| had.closes && is_same(had)),
            created_at: self.now,
        };
        self.tx.put_bill_payment(&record).await?;
        self.links.put(record, Some(amount_minor));
        let said = SaidPaid {
            amount_minor: Some(amount_minor),
            is_new: true,
        };
        let of = self.made.entry(record.bill).or_default();
        of.insert(record.transaction, said);
        let on = bill.id.on;
        let text = format!("{} {on} {amount_minor}", one.transaction);
        self.written.linked.push(text);
        Ok(())
    }

    /// Writes the links and refusals of `asked`. `stored` is as the request found it.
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
            // The item's own are there, with what they pay.
            if link.bill.item != self.item {
                self.links.put(link, None);
            }
        }
        let scope = BillPaymentScope::These(&ids);
        let rows = self.tx.payments_for_bills(scope).await?.rows.into_iter();
        let rows = rows.filter(|row| row.posted_on <= today);
        let rows: BTreeMap<_, _> = rows.map(|row| (row.transaction, row)).collect();
        // What only confirms a link comes first, so that no other payment of the request takes its
        // place before it is said.
        let mut new = Vec::new();
        for one in &asked.paid_by {
            let bill = stored.bills.get(self.bill(one.due_on));
            let bill = bill.ok_or(LedgerError::Invalid(NO_BILL))?;
            let paid = rows.get(&one.transaction);
            let paid = paid.ok_or(LedgerError::Invalid(NOT_A_PAYMENT))?;
            match self.confirms(one) {
                None => new.push((one, bill, paid)),
                Some(link) => {
                    // What it pays now may be less than the link says.
                    let said = SaidPaid {
                        amount_minor: one.minor_units,
                        is_new: false,
                    };
                    let of = self.made.entry(link.bill).or_default();
                    of.insert(link.transaction, said);
                    if person(&link).is_none_or(|by| self.speaker.takes_over(by)) {
                        self.take_over(link).await?;
                    }
                }
            }
        }
        for (one, bill, paid) in new {
            self.link(one, (bill, stored), paid).await?;
        }
        Ok(())
    }
}
