//! What payments take off budgets (rule 7).
//!
//! What a payment paid of a bill is no budget's spending. A payment that may be a bill's takes no
//! more than the bill still holds, the smallest if it may be one of several: whichever it turns
//! out to be, what is held for the bill and what is left of the budget then cover it. Of a payment
//! linked in part, that goes for the rest.

use std::collections::BTreeMap;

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

pub(super) fn spending(book: &Book<'_>, bills: &BTreeMap<BillId, Bill>) -> Vec<BudgetSpending> {
    let least_held = least_held(book, bills);
    let mut out = Vec::new();
    for (at, paid) in book.payments.iter().enumerate() {
        let rest = paid.rest();
        if rest == 0 {
            continue;
        }
        let taken = least_held.get(&at).map_or(rest, |held| rest.min(*held));
        let mut withheld = paid.amount() - taken;
        for (category, amount) in withheld_first(book, paid) {
            let amount = i128::from(amount);
            let kept_off = withheld.min(amount.max(0));
            withheld -= kept_off;
            // It is between 0 and the part, or the part itself.
            let Ok(minor_units) = i64::try_from(amount - kept_off) else {
                continue;
            };
            if minor_units != 0 {
                out.push(BudgetSpending {
                    transaction: paid.payment.transaction,
                    posted_on: paid.payment.posted_on,
                    category,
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

/// For the place of each payment in question, the least that a held bill it may be still holds.
fn least_held(book: &Book<'_>, bills: &BTreeMap<BillId, Bill>) -> BTreeMap<usize, i128> {
    let mut least = BTreeMap::new();
    for bill in bills.values().filter(|bill| bill.is_held) {
        let held = i128::from(bill.held_minor);
        for at in may_be(book, &book.bills[&bill.id]) {
            let known = least.entry(at).or_insert(held);
            *known = held.min(*known);
        }
    }
    least
}

/// Its parts, those in the category of a bill it paid first: what it paid comes out of them.
fn withheld_first(book: &Book<'_>, paid: &Paid<'_>) -> Vec<(Option<CategoryId>, i64)> {
    let paid_in = |category: Option<CategoryId>| {
        let mut bills = paid.links.iter().filter_map(|(id, _)| book.bills.get(id));
        bills.any(|bill| bill.due.category == category)
    };
    let parts = paid.payment.parts.iter();
    let mut parts: Vec<_> = parts
        .map(|part| (part.category, part.amount_minor))
        .collect();
    parts.sort_by_key(|part| !paid_in(part.0));
    parts
}
