//! Whether the bills are, once a request is written and the payments are matched, as the request
//! says. This looks at the bills alone and at nothing that the writer worked out, so whatever a
//! request says at once, it holds whole or nothing of it is written.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{Bill, BillId, BillLink, BillSaid, BillState, Bills, Weight};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use jiff::civil::Date;

use super::refused::{
    not_as_said, not_paid_by, nothing_paid, paid_again, paid_already, paid_by_others,
};
use super::{BillAnswerInput, NO_BILL};
use crate::bills::stored::is_open;
use crate::ledger::LedgerError;

/// Whether payments close `bill`: they are all that it asks, or a part of it that the bill's mark,
/// or what was `said` of it, makes all.
pub(super) fn is_closed_by_payments(bill: &Bill, said: Option<BillSaid>) -> bool {
    let is_all = bill.is_approximate
        || said == Some(BillSaid::PaidInFull)
        || bill.payments.iter().any(|link| link.closes);
    bill.paid_minor > 0 && (is_all || bill.paid_minor >= bill.amount.minor_units)
}

/// What a request said, against which the bills are held.
pub(super) struct Outcome<'a> {
    pub(super) item: PlannedItemId,
    pub(super) answers: &'a [BillAnswerInput],
    /// The bills that payments closed before the request.
    pub(super) were_paid: BTreeSet<Date>,
    /// Those of which it was said before that a part was all of it.
    pub(super) were_whole: BTreeSet<Date>,
    /// What each payment pays that the request linked, or linked for another amount.
    pub(super) made: BTreeMap<BillId, BTreeMap<TransactionId, i64>>,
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
            is_paid_once(bill, made)?;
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

/// Whether each payment that was `made` to pay `bill` pays what was said, and those linked by hand
/// no more together than it asks. One alone may be more.
fn is_paid_once(bill: &Bill, made: &BTreeMap<TransactionId, i64>) -> Result<(), LedgerError> {
    let on = bill.id.on;
    let pays = bill.payments.iter();
    let pays: BTreeMap<TransactionId, i64> = pays
        .map(|link| (link.transaction, link.amount_minor))
        .collect();
    let mut said = made.iter();
    if let Some((payment, _)) = said.find(|(payment, said)| pays.get(payment) != Some(said)) {
        return Err(not_paid_by(*payment, on));
    }
    let by_hand = bill.payments.iter();
    let by_hand = by_hand.filter(|link| link.basis.weight() > Weight::Coffer);
    let by_hand: Vec<&BillLink> = by_hand.collect();
    let paid = by_hand.iter().map(|link| i128::from(link.amount_minor));
    let left = i128::from(bill.amount.minor_units) - paid.sum::<i128>();
    if by_hand.len() > 1 && (left < 0 || bill.is_approximate) {
        let payments = by_hand.iter().map(|link| link.transaction);
        return Err(paid_by_others(on, 0, payments));
    }
    Ok(())
}
