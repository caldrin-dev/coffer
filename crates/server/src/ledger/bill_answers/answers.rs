//! What a request answers for bills, and what is taken back. What an answer does to payments is
//! decided from the bill as the request found it, whatever else the request says of its payments.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{Bill, BillSaid, EARLY_DAYS, Weight};
use coffer_domain::ids::TransactionId;
use coffer_domain::plan::CalendarMonth;
use coffer_store::{BillPaymentRecord, BillRefusalRecord, SaidBy};
use jiff::Span;
use jiff::civil::Date;

use super::links::person;
use super::outcome::{is_closed_by_payments, is_paid_by_hand};
use super::refused::a_few;
use super::writer::Writer;
use super::{BillAnswerInput, NO_BILL};
use crate::bills::stored::StoredBills;
use crate::bills::whose::About;
use crate::ledger::LedgerError;

impl Writer<'_> {
    /// Makes theirs the links that count for each bill of which a member says in `asked` that they
    /// were all of it, and says whether there was one to take over. `stored` is as the payments were
    /// matched last, so those that coffer linked for this very request are among them. So no agent
    /// takes one off, moves it or makes it less, for whichever item, and coffer doesn't judge it
    /// again. Taking the answer back takes them back, and coffer matches the payments anew.
    pub(super) async fn vouch_for_links(
        &mut self,
        asked: &[BillAnswerInput],
        stored: &StoredBills,
    ) -> Result<bool, LedgerError> {
        if !self.speaker.is_member() {
            return Ok(false);
        }
        let whole = asked.iter().filter(|one| one.said == BillSaid::PaidInFull);
        let bills = whole.filter_map(|one| stored.bills.get(self.bill(one.due_on)));
        let links = bills.flat_map(|bill| &bill.payments);
        let others = links.filter(|link| link.basis.weight() < Weight::Member);
        let others: BTreeMap<_, _> = others
            .map(|link| ((link.transaction, link.bill), link))
            .collect();
        let records = stored.links().filter_map(|one| {
            let counts = others.get(&(one.transaction, one.bill))?;
            let mut record = *one;
            // coffer's own is of the whole payment, and theirs for the part that counts.
            if counts.basis.weight() == Weight::Coffer {
                record.amount_minor = counts.amount_minor;
            }
            Some(record)
        });
        let records: Vec<BillPaymentRecord> = records.collect();
        for link in &records {
            self.take_over(*link).await?;
        }
        Ok(!records.is_empty())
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

    /// Those of `asked` that say something new, once what they replace is gone. One a member says
    /// after an agent becomes the member's, with what "still owed" said of payments.
    pub(super) async fn clear_answers<'b>(
        &mut self,
        asked: &'b [BillAnswerInput],
    ) -> Result<Vec<&'b BillAnswerInput>, LedgerError> {
        let mut new = Vec::new();
        for one in asked {
            let on = one.due_on;
            let had = self.answers.get(&on).copied();
            let was = had.map(|had| had.answer.said);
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
                    new.push(one);
                }
                continue;
            }
            self.delete_answer(on).await?;
            if was == Some(BillSaid::StillOwed) {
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

    /// Refuses to say that the payments of the bill of `on` aren't the item's while they pay other
    /// bills of it: those would open without a word.
    fn pay_no_other(&self, on: Date, paying: &[BillPaymentRecord]) -> Result<(), LedgerError> {
        let payments = paying.iter().map(|link| link.transaction);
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

    /// Whether this request says that a payment paid the bill of `on`.
    fn links_payment(&self, on: Date) -> bool {
        self.made.contains_key(&self.bill(on))
    }

    /// Whether what `asked` does rests on the bill as this request's payments leave it: "paid
    /// another way" asks for its candidates, and "that was all of it" whether they pay it whole.
    pub(super) fn rests_on_payments(&self, asked: &BillAnswerInput) -> bool {
        match asked.said {
            BillSaid::PaidAnotherWay => true,
            BillSaid::PaidInFull => self.links_payment(asked.due_on),
            BillSaid::StillOwed | BillSaid::Skipped => false,
        }
    }

    /// Answers for `bill`. It was read after this request's payments were written if the answer
    /// [rests on them](Self::rests_on_payments). Whether the bill is then as the answer says is for
    /// [`Outcome`](super::outcome::Outcome) to see.
    pub(super) async fn answer(
        &mut self,
        asked: &BillAnswerInput,
        bill: &Bill,
    ) -> Result<(), LedgerError> {
        let on = asked.due_on;
        match asked.said {
            BillSaid::StillOwed => {
                self.unsettle(on).await?;
                // All that is left of what closed it goes, not only what would close it still, and
                // so do coffer's links that weren't needed: they would pay it once the others are gone.
                if self.were_paid.contains(&on) {
                    let paying = self.links.that_may_pay(bill.id);
                    self.pay_no_other(on, &paying)?;
                    for link in &paying {
                        self.refuse(link.transaction, Some(on)).await?;
                    }
                }
                self.vouch_for_refusals(on).await?;
            }
            BillSaid::PaidAnotherWay => {
                let may_be = &bill.may_be_paid_by;
                if !may_be.shown.is_empty() && !is_closed_by_payments(bill, None) {
                    return Err(LedgerError::MayHavePaid {
                        on,
                        payments: may_be.shown.iter().map(|one| one.transaction).collect(),
                        others: may_be.others,
                    });
                }
            }
            // The payments it is said beside pay all of it, so it is true already. An agent's isn't
            // kept. A member's is, so that no agent opens the bill through those payments.
            BillSaid::PaidInFull if self.links_payment(on) && is_paid_by_hand(bill) => {
                self.whole_by_hand.insert(on);
                if !self.speaker.is_member() {
                    return Ok(());
                }
            }
            // The links that were all of it are taken over once the payments are matched.
            BillSaid::PaidInFull | BillSaid::Skipped => {}
        }
        if self.answers.contains_key(&on) {
            return Ok(());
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
