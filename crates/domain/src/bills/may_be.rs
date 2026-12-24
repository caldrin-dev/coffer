//! The payments that may be an open bill's, and why coffer didn't link them (rule 5).

use std::collections::{BTreeMap, BTreeSet};

use super::EARLY_DAYS;
use super::book::{Book, Paid, Standing, days_from};
use super::matching::{is_in_category, is_partly_in_category, judge};
use super::types::Weight;
use crate::ids::TransactionId;

/// The most payments shown for one bill or one item: the closest in amount.
pub const MOST_CANDIDATES: usize = 5;

/// Why coffer didn't link a payment to a bill by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotLinked {
    /// It isn't the bill's amount, or is more than a name may pay, or less than it may of an
    /// approximate bill.
    AmountDiffers,
    /// It could be another item's too.
    SeveralBills,
    /// Its biller also sells other things, and it is over a tenth off.
    AlsoSells,
    /// It is too long after the bill's date.
    OutOfDays,
    /// It hasn't the name confirmed for the item.
    NoName,
    /// It may be a duplicate, which coffer never links.
    MayBeDuplicate,
    /// A part of it is linked already, and coffer links only a whole payment.
    PartlyLinked,
    /// Matching hasn't reached the item, or failed for it.
    NotMatchedYet,
}

/// A payment that may be a bill's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub transaction: TransactionId,
    pub why: NotLinked,
}

/// The payments shown for a bill or an item, the closest in amount first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Candidates {
    pub shown: Vec<Candidate>,
    /// How many others that may be its own, or are filed in its category at another amount, have
    /// something linked to nothing and are not shown.
    pub others: usize,
}

/// Whether `amount` of `paid` has what a payment of `of` for this bill has, linked or not: the
/// item's name at any amount, or the category, or none yet, at half to double `of`.
pub(super) fn looks_like(paid: &Paid<'_>, amount: i128, bill: &Standing<'_>, of: i128) -> bool {
    is_since(paid, bill)
        && (paid.has_name_of(bill.item.item)
            || is_partly_in_category(paid, bill.due) && amount * 2 >= of && amount <= of * 2)
}

/// Whether it is in the bill's currency and posted from 7 days before its date on.
fn is_since(paid: &Paid<'_>, bill: &Standing<'_>) -> bool {
    bill.due.amount.currency == paid.payment.amount.currency
        && days_from(bill.due.on, paid.payment.posted_on) >= -EARLY_DAYS
}

/// Whether nobody and nothing said what `paid`, or its rest, is to this bill. The rest of one
/// that an agent linked to a date of the item isn't offered for another date of it: a member who
/// refused it would take off the agent's link too.
fn is_free(book: &Book<'_>, paid: &Paid<'_>, bill: &Standing<'_>) -> bool {
    let is_its = |&(id, by): &(super::BillId, Weight)| {
        id == bill.id() || id.item == bill.item.item && by < Weight::Member
    };
    paid.rest() > 0
        && bill.takes_payments()
        && !book.is_refused(paid.payment.transaction, bill.item.item)
        && !paid.links.iter().any(is_its)
}

/// The places of the payments of which all, or the part linked to nothing, may be this bill's, or
/// its rest once a part of it is paid.
pub(super) fn may_be(book: &Book<'_>, bill: &Standing<'_>) -> BTreeSet<usize> {
    if !bill.takes_payments() {
        return BTreeSet::new();
    }
    let named = book.named_since(bill).iter();
    let places = named
        .chain(book.filed_since(None, bill))
        .chain(book.filed_since(bill.due.category, bill));
    let left = bill.left();
    let is_it = |at: &usize| {
        let paid = &book.payments[*at];
        looks_like(paid, paid.rest(), bill, left) && is_free(book, paid, bill)
    };
    places.copied().filter(is_it).collect()
}

/// The payments to show for `bills`, one bill or the open ones of an item.
pub(super) fn candidates(book: &Book<'_>, bills: &[&Standing<'_>]) -> Candidates {
    // For the place of each payment, the bill it is closest to.
    let mut closest = BTreeMap::new();
    for &bill in bills {
        for at in may_be(book, bill) {
            let off = (book.payments[at].rest() - bill.left()).abs();
            let known = closest.entry(at).or_insert((off, bill));
            if off < known.0 {
                *known = (off, bill);
            }
        }
    }
    let mut others = BTreeSet::new();
    for &bill in bills {
        if bill.due.category.is_some() && bill.takes_payments() {
            let is_other = |at: &usize| {
                let paid = &book.payments[*at];
                !closest.contains_key(at) && is_since(paid, bill) && is_free(book, paid, bill)
            };
            let filed = book.filed_since(bill.due.category, bill).iter();
            others.extend(filed.copied().filter(is_other));
        }
    }
    let others = others.len() + closest.len().saturating_sub(MOST_CANDIDATES);
    let mut found: Vec<_> = closest.into_iter().collect();
    // Places follow the day and then the transaction.
    found.sort_by_key(|&(at, (off, _))| (off, at));
    let shown = found.into_iter().take(MOST_CANDIDATES);
    let shown = shown.map(|(at, (_, bill))| Candidate {
        transaction: book.payments[at].payment.transaction,
        why: why(book, &book.payments[at], bill),
    });
    Candidates {
        shown: shown.collect(),
        others,
    }
}

/// Why `paid`, which may be this bill's, wasn't linked to it.
fn why(book: &Book<'_>, paid: &Paid<'_>, bill: &Standing<'_>) -> NotLinked {
    if paid.payment.may_be_duplicate {
        return NotLinked::MayBeDuplicate;
    }
    if paid.is_linked() {
        return NotLinked::PartlyLinked;
    }
    if !paid.has_name_of(bill.item.item) {
        // Only a name says that a payment is an approximate bill's.
        if !bill.item.names.is_empty() || bill.due.is_approximate {
            return NotLinked::NoName;
        }
        if paid.payment.amount != bill.due.amount || !is_in_category(paid, bill.due) {
            return NotLinked::AmountDiffers;
        }
        if !paid.named.is_empty() {
            return NotLinked::SeveralBills;
        }
    }
    match judge(book, paid) {
        // By its amount alone it is judged for the dates near it, which this one may not be.
        Err(NotLinked::NoName) if bill.item.names.is_empty() => NotLinked::OutOfDays,
        Err(why) => why,
        Ok(_) => NotLinked::NotMatchedYet,
    }
}
