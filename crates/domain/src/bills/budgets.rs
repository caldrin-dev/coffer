//! What payments take off budgets (rule 7).
//!
//! What a payment paid of a bill is no budget's spending. A payment that may be a bill's takes no
//! more than the bill still holds, the smallest if it may be one of several: whichever it turns
//! out to be, what is held for the bill and what is left of the budget then cover it.

use jiff::civil::Date;

use super::book::{Book, Paid};
use super::may_be::may_be;
use super::state::Bill;
use super::types::BillId;
use crate::ids::{CategoryId, TransactionId};
use crate::money::Money;

/// What one part of a payment takes off its category's budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetSpending {
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub category: Option<CategoryId>,
    /// Negative for a split that gave money back.
    pub amount: Money,
}

pub(super) fn spending<'b>(
    book: &Book<'_>,
    bill: impl Fn(BillId) -> Option<&'b Bill>,
) -> Vec<BudgetSpending> {
    let mut out = Vec::new();
    for paid in &book.payments {
        let transaction = paid.payment.transaction;
        let linked = book.linked(transaction);
        let taken = match linked {
            Some(linked) => paid.amount() - linked,
            None => least_held(book, paid, &bill).map_or(paid.amount(), |h| h.min(paid.amount())),
        };
        if linked.is_some() && taken == 0 {
            continue;
        }
        let mut withheld = paid.amount() - taken;
        for part in withheld_first(book, paid) {
            let amount = i128::from(part.1);
            let kept_off = withheld.min(amount.max(0));
            withheld -= kept_off;
            // It is between 0 and the part, or the part itself.
            let Ok(minor_units) = i64::try_from(amount - kept_off) else {
                continue;
            };
            if minor_units != 0 {
                out.push(BudgetSpending {
                    transaction,
                    posted_on: paid.payment.posted_on,
                    category: part.0,
                    amount: Money {
                        minor_units,
                        ..paid.payment.amount
                    },
                });
            }
        }
    }
    out
}

/// The least that a bill it may be, and that is held, still holds. `None` when none is held.
fn least_held<'b>(
    book: &Book<'_>,
    paid: &Paid<'_>,
    bill: &impl Fn(BillId) -> Option<&'b Bill>,
) -> Option<i128> {
    book.bills
        .values()
        .filter(|standing| may_be(book, paid, standing))
        .filter_map(|standing| bill(standing.id()))
        .filter(|bill| bill.is_held)
        .map(|bill| i128::from(bill.held_minor))
        .min()
}

/// Its parts, those in the category of a bill it paid first: what it paid comes out of them.
fn withheld_first(book: &Book<'_>, paid: &Paid<'_>) -> Vec<(Option<CategoryId>, i64)> {
    let transaction = paid.payment.transaction;
    let paid_in = |category: Option<CategoryId>| {
        book.bills.values().any(|bill| {
            bill.due.category == category
                && bill
                    .links
                    .iter()
                    .any(|link| link.transaction == transaction)
        })
    };
    let parts = paid.payment.parts.iter();
    let mut parts: Vec<_> = parts
        .map(|part| (part.category, part.amount_minor))
        .collect();
    if parts.len() > 1 {
        parts.sort_by_key(|part| !paid_in(part.0));
    }
    parts
}
