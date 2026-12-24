//! The payments that may be an open bill's, and why coffer didn't link them (rule 5).

use super::EARLY_DAYS;
use super::book::{Book, Paid, Standing, days_from};
use super::matching::{is_in_category, is_partly_in_category, judge};
use crate::ids::TransactionId;

/// The most payments shown for one bill or one item: the closest in amount.
pub const MOST_CANDIDATES: usize = 5;

/// Why coffer didn't link a payment to a bill by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotLinked {
    /// It isn't the bill's amount, or is more than a name may pay.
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
    /// How many others that may be its own, or are filed in its category at another amount, are
    /// linked to nothing and not shown.
    pub others: usize,
}

/// Whether `paid` has what a payment of `of` for this bill has, linked or not: the item's name at
/// any amount, or the category, or none yet, at half to double `of`.
pub(super) fn looks_like(paid: &Paid<'_>, bill: &Standing<'_>, of: i128) -> bool {
    let amount = paid.amount();
    is_since(paid, bill)
        && (paid.has_name_of(bill.item.item)
            || is_partly_in_category(paid, bill.due) && amount * 2 >= of && amount <= of * 2)
}

/// Whether it is in the bill's currency and posted from 7 days before its date on.
fn is_since(paid: &Paid<'_>, bill: &Standing<'_>) -> bool {
    bill.due.amount.currency == paid.payment.amount.currency
        && days_from(bill.due.on, paid.payment.posted_on) >= -EARLY_DAYS
}

/// Whether nobody and nothing said what `paid` is to this bill.
fn is_free(book: &Book<'_>, paid: &Paid<'_>, bill: &Standing<'_>) -> bool {
    let transaction = paid.payment.transaction;
    bill.takes_payments()
        && book.linked(transaction).is_none()
        && !book.is_refused(transaction, bill.item.item)
}

/// Whether `paid` may be this bill's, or its rest once a part of it is paid.
pub(super) fn may_be(book: &Book<'_>, paid: &Paid<'_>, bill: &Standing<'_>) -> bool {
    looks_like(paid, bill, bill.left()) && is_free(book, paid, bill)
}

/// The payments to show for `bills`, one bill or the open ones of an item.
pub(super) fn candidates(book: &Book<'_>, bills: &[&Standing<'_>]) -> Candidates {
    let mut found = Vec::new();
    let mut others = 0;
    for paid in &book.payments {
        let own = bills.iter().filter(|bill| may_be(book, paid, bill));
        let off = |bill: &&&Standing<'_>| (paid.amount() - bill.left()).abs();
        if let Some(bill) = own.min_by_key(off) {
            found.push((off(&bill), paid, *bill));
        } else if bills.iter().any(|bill| is_of_category(book, paid, bill)) {
            others += 1;
        }
    }
    found.sort_by_key(|(off, paid, _)| (*off, paid.payment.posted_on, paid.payment.transaction));
    others += found.len().saturating_sub(MOST_CANDIDATES);
    let shown = found.into_iter().take(MOST_CANDIDATES);
    let shown = shown.map(|(_, paid, bill)| Candidate {
        transaction: paid.payment.transaction,
        why: why(book, paid, bill),
    });
    Candidates {
        shown: shown.collect(),
        others,
    }
}

/// Whether some of it is filed in the bill's category, whatever its amount.
fn is_of_category(book: &Book<'_>, paid: &Paid<'_>, bill: &Standing<'_>) -> bool {
    let mut parts = paid.payment.parts.iter();
    is_free(book, paid, bill)
        && is_since(paid, bill)
        && parts.any(|part| part.category.is_some() && part.category == bill.due.category)
}

/// Why `paid`, which may be this bill's, wasn't linked to it.
fn why(book: &Book<'_>, paid: &Paid<'_>, bill: &Standing<'_>) -> NotLinked {
    if paid.payment.may_be_duplicate {
        return NotLinked::MayBeDuplicate;
    }
    if !paid.has_name_of(bill.item.item) {
        if !bill.item.names.is_empty() {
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
