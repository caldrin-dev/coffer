//! What payments take off budgets (rule 7).
//!
//! What a payment paid of a bill is no budget's spending. Of a payment linked in part, all of
//! this goes for the rest.
//!
//! A payment that may be a held bill's is lowered to what the bill still holds, the smallest if
//! it may be one of several: whichever it turns out to be, what is held for the bill and what is
//! left of the budget then cover it. One payment pays one bill, so in each category and month no
//! more payments are lowered than there are held bills that those in question may be. They are the
//! ones that this lowers most, which covers any others being those that paid. The rest count in
//! full.
//!
//! It goes by category and month because budgets add these up and never divide them: those of one
//! category share what is spent in it.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use jiff::civil::Date;

use super::asked::{Asked, pool};
use super::book::{Book, Paid};
use crate::ids::{CategoryId, TransactionId};
use crate::money::Money;

/// What a payment takes off the budgets of one category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetSpending {
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub category: Option<CategoryId>,
    /// Negative for a split that gave money back.
    pub amount: Money,
}

/// What a payment has in one category that is linked to nothing.
struct Share<'a> {
    paid: &'a Paid<'a>,
    category: Option<CategoryId>,
    amount: i128,
    /// What it is lowered by if the payment is one of those lowered.
    excess: i128,
}

/// `asked` are the payments in question.
pub(super) fn spending(book: &Book<'_>, mut asked: Asked) -> Vec<BudgetSpending> {
    let mut shares = shares(book, &asked.least_held);
    let mut by_excess: Vec<_> = shares.iter_mut().filter(|one| one.excess > 0).collect();
    // Equal ones stay in the order of the book.
    by_excess.sort_by_key(|share| Reverse(share.excess));
    for share in by_excess {
        let bills = asked.bills_in.get_mut(&pool(share.paid, share.category));
        if let Some(bills) = bills.filter(|bills| **bills > 0) {
            *bills -= 1;
            share.amount -= share.excess;
        }
    }
    let spent = shares.iter().filter_map(|share| {
        // It is between 0 and what is filed there, or that itself.
        let minor_units = i64::try_from(share.amount).ok()?;
        let payment = share.paid.payment;
        (minor_units != 0).then_some(BudgetSpending {
            transaction: payment.transaction,
            posted_on: payment.posted_on,
            category: share.category,
            amount: Money {
                minor_units,
                ..payment.amount
            },
        })
    });
    spent.collect()
}

fn shares<'a>(book: &'a Book<'a>, least_held: &BTreeMap<usize, i128>) -> Vec<Share<'a>> {
    let mut shares = Vec::new();
    for (at, paid) in book.payments.iter().enumerate() {
        let rest = paid.rest();
        if rest == 0 {
            continue;
        }
        let mut linked = paid.amount() - rest;
        let held = least_held.get(&at);
        let mut excess = held.map_or(0, |held| (rest - held).max(0));
        for (category, filed) in by_category(book, paid) {
            let amount = filed - take(&mut linked, filed);
            shares.push(Share {
                paid,
                category,
                amount,
                excess: take(&mut excess, amount),
            });
        }
    }
    shares
}

/// Takes as much of `from` as fits in `most`, which is below 0 for money given back.
fn take(from: &mut i128, most: i128) -> i128 {
    let taken = most.max(0).min(*from);
    *from -= taken;
    taken
}

/// What of it is filed in each category, that of a bill it paid first: what it paid comes out of
/// there.
fn by_category(book: &Book<'_>, paid: &Paid<'_>) -> Vec<(Option<CategoryId>, i128)> {
    let paid_in = |category: Option<CategoryId>| {
        let mut bills = paid.links.iter().filter_map(|(id, _)| book.bills.get(id));
        bills.any(|bill| bill.due.category == category)
    };
    let mut filed: BTreeMap<_, i128> = BTreeMap::new();
    for part in &paid.payment.parts {
        *filed.entry(part.category).or_default() += i128::from(part.amount_minor);
    }
    let mut filed: Vec<_> = filed.into_iter().collect();
    filed.sort_by_key(|(category, _)| !paid_in(*category));
    filed
}
