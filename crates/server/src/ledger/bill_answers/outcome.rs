//! Whether the bills are, once a request is written and the payments are matched, as the request
//! says and as members left them. This looks at the bills alone and at nothing that the writer
//! worked out, so whatever a request says at once, it holds whole or nothing of it is written.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{Bill, BillId, BillLink, BillSaid, BillState, Bills, Weight};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use jiff::civil::Date;

use super::refused::{
    not_as_said, not_paid_by, nothing_paid, paid_again, paid_already, paid_by_others, paid_for_less,
};
use super::{BillAnswerInput, NO_BILL};
use crate::bills::stored::{StoredBills, is_open};
use crate::bills::whose::{About, Speaker};
use crate::ledger::LedgerError;

/// Whether payments close `bill`: they are all that it asks, or a part of it that the bill's mark,
/// or what was `said` of it, makes all.
pub(super) fn is_closed_by_payments(bill: &Bill, said: Option<BillSaid>) -> bool {
    let is_all = bill.is_approximate
        || said == Some(BillSaid::PaidInFull)
        || bill.payments.iter().any(|link| link.closes);
    bill.paid_minor > 0 && (is_all || bill.paid_minor >= bill.amount.minor_units)
}

/// The bills, of any item, that a member said were paid in full and that are, before an agent says
/// something. Their payments may be coffer's or an agent's links by now, if the member's count no
/// more, and still no agent opens the bill. None of it is in a member's way.
pub(super) struct ClosedByMembers {
    speaker: Speaker,
    bills: Vec<BillId>,
}

impl ClosedByMembers {
    pub(super) fn new(speaker: Speaker, stored: &StoredBills) -> Self {
        let answers = stored.answers().filter(|_| !speaker.is_member());
        let whole = answers.filter(|one| {
            one.by.weight() == Weight::Member && one.answer.said == BillSaid::PaidInFull
        });
        let bills = whole.map(|one| one.answer.bill);
        let bills = bills.filter(|bill| is_paid(&stored.bills, *bill));
        Self {
            speaker,
            bills: bills.collect(),
        }
    }

    /// # Errors
    ///
    /// [`LedgerError::BillConflict`] for the first that isn't paid any more.
    pub(super) fn check(&self, bills: &Bills) -> Result<(), LedgerError> {
        let mut opened = self.bills.iter().filter(|bill| !is_paid(bills, **bill));
        let opened = opened.next().map(|bill| About::Bill(bill.on));
        self.speaker.take_away(opened)
    }
}

/// Refuses an agent what closes a bill of `item` by a lower amount alone: payments that were a part
/// of what it cost `before` are all of what it costs `now`, and nobody said that they were all.
/// It is on no list of what agents closed, so nobody would hear of the rest. A bill of which nothing
/// was paid `before` may find a payment of its new amount.
///
/// # Errors
///
/// [`LedgerError::BillConflict`] naming the first such bill.
pub(super) fn closes_none_for_less(
    speaker: Speaker,
    item: PlannedItemId,
    before: &Bills,
    now: &Bills,
) -> Result<(), LedgerError> {
    if speaker.is_member() {
        return Ok(());
    }
    let mut bills = now.of(item).filter(|bill| {
        let had = before.get(bill.id).filter(|had| had.paid_minor > 0);
        let is_all = bill.paid_minor > 0 && bill.paid_minor >= bill.amount.minor_units;
        is_all && had.is_some_and(|had| bill.paid_minor < had.amount.minor_units)
    });
    bills
        .next()
        .map_or(Ok(()), |bill| Err(paid_for_less(bill.id.on)))
}

fn is_paid(bills: &Bills, bill: BillId) -> bool {
    let bill = bills.get(bill);
    bill.is_some_and(|bill| bill.state == BillState::Paid)
}

/// What a request says that a payment paid of a bill.
#[derive(Debug, Clone, Copy)]
pub(super) struct SaidPaid {
    /// How much, unless it only confirms a link and doesn't say.
    pub(super) amount_minor: Option<i64>,
    /// Whether the request linked it, or for another amount. Else it confirms a link.
    pub(super) is_new: bool,
}

/// What a request said, against which the bills are held.
pub(super) struct Outcome<'a> {
    pub(super) item: PlannedItemId,
    pub(super) answers: &'a [BillAnswerInput],
    /// The bills that payments closed before the request.
    pub(super) were_paid: BTreeSet<Date>,
    /// Those of which it was said before that a part was all of it.
    pub(super) were_whole: BTreeSet<Date>,
    /// What it says that each payment paid.
    pub(super) made: BTreeMap<BillId, BTreeMap<TransactionId, SaidPaid>>,
}

impl Outcome<'_> {
    /// # Errors
    ///
    /// [`LedgerError::BillConflict`] for the first bill that isn't as the request says;
    /// [`LedgerError::Invalid`] for an answer to a date without a bill.
    pub(super) fn check(&self, bills: &Bills) -> Result<(), LedgerError> {
        for one in self.answers {
            let (item, on) = (self.item, one.due_on);
            let bill = bills.get(BillId { item, on });
            self.is_as_said(one.said, bill.ok_or(LedgerError::Invalid(NO_BILL))?)?;
        }
        for (bill, made) in &self.made {
            let bill = bills.get(*bill).ok_or(LedgerError::Invalid(NO_BILL))?;
            is_paid_as_said(bill, made)?;
            if made.values().any(|said| said.is_new) {
                is_paid_once(bill)?;
            }
        }
        Ok(())
    }

    fn is_as_said(&self, said: BillSaid, bill: &Bill) -> Result<(), LedgerError> {
        let on = bill.id.on;
        let (is_so, is_paid) = (bill.state, is_closed_by_payments(bill, None));
        let holds = match said {
            BillSaid::StillOwed => {
                let is_paid_again = !bill.payments.is_empty() && self.were_paid.contains(&on);
                if is_paid_again || is_paid {
                    let payments = bill.payments.iter().map(|link| link.transaction);
                    return Err(paid_again(on, payments));
                }
                is_open(bill) && bill.is_said_owed
            }
            BillSaid::PaidInFull if bill.payments.is_empty() => return Err(nothing_paid(on)),
            // Said before, it was so until the rest was paid too.
            BillSaid::PaidInFull if self.were_whole.contains(&on) => is_so == BillState::Paid,
            _ if is_paid => return Err(paid_already(on)),
            BillSaid::PaidInFull | BillSaid::PaidAnotherWay => is_so == BillState::Paid,
            BillSaid::Skipped => is_so == BillState::Skipped,
        };
        if holds {
            Ok(())
        } else {
            Err(not_as_said(on, said.as_str()))
        }
    }
}

/// Whether each payment pays what was `said` of `bill`, by what the payments are now.
fn is_paid_as_said(
    bill: &Bill,
    said: &BTreeMap<TransactionId, SaidPaid>,
) -> Result<(), LedgerError> {
    let pays = bill.payments.iter();
    let pays: BTreeMap<TransactionId, i64> = pays
        .map(|link| (link.transaction, link.amount_minor))
        .collect();
    for (payment, said) in said {
        let pays = pays.get(payment).copied();
        if pays.is_none() || said.amount_minor.is_some() && said.amount_minor != pays {
            return Err(not_paid_by(*payment, bill.id.on, pays));
        }
    }
    Ok(())
}

/// Whether the payments linked by hand pay `bill` no more together than it asks. One alone may be
/// more.
fn is_paid_once(bill: &Bill) -> Result<(), LedgerError> {
    let by_hand = bill.payments.iter();
    let by_hand = by_hand.filter(|link| link.basis.weight() > Weight::Coffer);
    let by_hand: Vec<&BillLink> = by_hand.collect();
    let paid = by_hand.iter().map(|link| i128::from(link.amount_minor));
    let left = i128::from(bill.amount.minor_units) - paid.sum::<i128>();
    if by_hand.len() > 1 && (left < 0 || bill.is_approximate) {
        let payments = by_hand.iter().map(|link| link.transaction);
        return Err(paid_by_others(bill.id.on, 0, payments));
    }
    Ok(())
}
