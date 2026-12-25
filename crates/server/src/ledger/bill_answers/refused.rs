//! What somebody is told whose word doesn't fit what was paid: each names what is in the way and
//! what to send instead.

use std::fmt::Display;

use coffer_domain::bills::BillId;
use coffer_domain::ids::TransactionId;
use jiff::civil::Date;

use crate::http::problem::ProblemCode;
use crate::ledger::LedgerError;

/// The most bills, dates or payments that a refusal names. It counts the others.
const MOST_NAMED: usize = 5;

pub(super) fn a_few(all: impl ExactSizeIterator<Item: Display>) -> String {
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

pub(super) fn paid_already(on: Date) -> LedgerError {
    conflict(format!(
        "payments already paid the bill of {on}, so there is nothing to answer: if they aren't \
         this item's, name them in `not_paid_by` of the same request, and if it is owed again, say \
         `still_owed`"
    ))
}

/// Only a part of the bill of `on` is paid, and the amount planned now would make it all.
pub(super) fn paid_for_less(on: Date) -> LedgerError {
    conflict(format!(
        "payments paid only a part of the bill of {on}, and a lower amount alone doesn't make that \
         all of it: if it was, say `paid_in_full` of {on} too, which is then listed with what \
         nobody paid; if you were taking that back, leave it and tell the member"
    ))
}

pub(super) fn nothing_paid(on: Date) -> LedgerError {
    conflict(format!(
        "no payment counts for the bill of {on}, so nothing can have been all of it: name the \
         payment in `paid_by`, or say `paid_another_way` or `skipped`"
    ))
}

/// `payments` would pay the bill of `on` as soon as it is said to be still owed.
pub(super) fn paid_again(
    on: Date,
    payments: impl ExactSizeIterator<Item = TransactionId>,
) -> LedgerError {
    let payments = a_few(payments);
    conflict(format!(
        "once the bill of {on} is said to be still owed, coffer has it paid by {payments}: if that \
         isn't this item's, name it in `not_paid_by` of the same request; if it is, the bill needs \
         no answer once you name in `not_paid_by` the payments that aren't"
    ))
}

/// The bill of `on` wouldn't be as `said`.
pub(super) fn not_as_said(on: Date, said: &str) -> LedgerError {
    conflict(format!(
        "with all that this request says, the bill of {on} wouldn't be `{said}`: say what became \
         of it in a request of its own"
    ))
}

/// `payment` pays only `pays` of the bill of `on`, or nothing, and not what is said.
pub(super) fn not_paid_by(payment: TransactionId, on: Date, pays: Option<i64>) -> LedgerError {
    conflict(match pays {
        Some(pays) => format!(
            "payment {payment} pays {pays} minor units of the bill of {on}, and not what you say: \
             read the item's bills again, and send at most what is left of the payment in \
             `minor_units`"
        ),
        None => format!(
            "payment {payment} pays nothing of the bill of {on}, as other bills have all of it: \
             read them again, and first take back what was said of those that it didn't pay"
        ),
    })
}

/// `others` have so much of `payment` that only `rest` is left.
pub(super) fn taken(payment: TransactionId, rest: i64, others: &[BillId]) -> LedgerError {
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
pub(super) fn paid_by_others(
    on: Date,
    left: i128,
    others: impl ExactSizeIterator<Item = TransactionId>,
) -> LedgerError {
    let others = a_few(others);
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
