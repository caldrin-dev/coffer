//! What payments take off budgets, and what bills take of payments before a budget has any of it
//! (rule 7). The two add up to what each payment has filed in each category.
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
//! A split can give money back in one category: groceries of 150 with clothes of 50 taken back are
//! a payment of 100. If it paid a bill of 100, no budget has any of it, and all that was planned for
//! groceries is still needed. The 50 may be no help with that, as when more than 50 was overspent on
//! clothes. So the 150 are lowered to the 100 that the payment can pay of the bill, and what it gives
//! back counts in full.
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

/// What bills take of a payment in one category, so that its budgets don't have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakenOfPayment {
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub category: CategoryId,
    /// Never more than what is filed there. Negative where a split gave money back and all of the
    /// payment is linked: the budgets don't have that either.
    pub amount: Money,
}

/// What a payment has in one category.
struct Share<'a> {
    paid: &'a Paid<'a>,
    category: Option<CategoryId>,
    filed: i128,
    /// What of it the budgets have.
    spent: i128,
    /// What that is lowered by if the payment is one of those lowered.
    excess: i128,
}

impl Share<'_> {
    /// `None` for nothing.
    fn money(&self, minor_units: i128) -> Option<Money> {
        // It is between 0 and what is filed there, or that itself.
        let minor_units = i64::try_from(minor_units).ok()?;
        (minor_units != 0).then_some(Money {
            minor_units,
            ..self.paid.payment.amount
        })
    }
}

/// What each payment has in each category, divided between bills and budgets.
pub(super) struct Shares<'a>(Vec<Share<'a>>);

impl<'a> Shares<'a> {
    /// `asked` are the payments in question.
    pub fn new(book: &'a Book<'a>, mut asked: Asked) -> Self {
        let mut shares = shares(book, &asked.least_held);
        let mut by_excess: Vec<_> = shares.iter_mut().filter(|one| one.excess > 0).collect();
        // Equal ones stay in the order of the book.
        by_excess.sort_by_key(|share| Reverse(share.excess));
        for share in by_excess {
            let bills = asked.bills_in.get_mut(&pool(share.paid, share.category));
            if let Some(bills) = bills.filter(|bills| **bills > 0) {
                *bills -= 1;
                share.spent -= share.excess;
            }
        }
        Self(shares)
    }

    pub fn spending(&self) -> Vec<BudgetSpending> {
        let spent = self.0.iter().filter_map(|share| {
            Some(BudgetSpending {
                transaction: share.paid.payment.transaction,
                posted_on: share.paid.payment.posted_on,
                category: share.category,
                amount: share.money(share.spent)?,
            })
        });
        spent.collect()
    }

    /// What is filed nowhere is in no budget, so what bills take of that isn't said.
    pub fn taken(&self) -> Vec<TakenOfPayment> {
        let taken = self.0.iter().filter_map(|share| {
            Some(TakenOfPayment {
                transaction: share.paid.payment.transaction,
                posted_on: share.paid.payment.posted_on,
                category: share.category?,
                amount: share.money(share.filed - share.spent)?,
            })
        });
        taken.collect()
    }
}

fn shares<'a>(book: &'a Book<'a>, least_held: &BTreeMap<usize, i128>) -> Vec<Share<'a>> {
    let mut shares = Vec::new();
    for (at, paid) in book.payments.iter().enumerate() {
        let rest = paid.rest();
        let mut linked = paid.amount() - rest;
        let mut parts = Vec::new();
        for (category, filed) in by_category(book, paid) {
            // Once all of it is linked, what a split gave back is no budget's either.
            let spent = if rest == 0 {
                0
            } else {
                filed - take(&mut linked, filed)
            };
            parts.push((category, filed, spent));
        }
        let spends: i128 = parts.iter().map(|(_, _, spent)| (*spent).max(0)).sum();
        // It pays no more of a bill than its rest, which is less than it spends if it gave some back.
        let held = least_held.get(&at);
        let mut excess = held.map_or(0, |held| (spends - rest.min(*held)).max(0));
        for (category, filed, spent) in parts {
            shares.push(Share {
                paid,
                category,
                filed,
                spent,
                excess: take(&mut excess, spent),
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
