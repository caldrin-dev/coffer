//! What makes a payment one that may be an open bill's, and why coffer didn't link it (rule 5).
//! [`Offers`](super::offers::Offers) finds them.

use super::EARLY_DAYS;
use super::book::{Book, Paid, Standing, days_from};
use super::matching::{is_in_category, is_partly_in_category};
use super::types::{BillId, Weight};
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
    /// What of it is linked to nothing, above 0.
    pub left_minor: i64,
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
    paid.is_since(bill)
        && (paid.has_name_of(bill.item.item)
            || is_partly_in_category(paid, bill.due) && amount * 2 >= of && amount <= of * 2)
}

/// Whether all of `paid`, or the part linked to nothing, may be this bill's, or its rest once a
/// part of it is paid.
pub(super) fn may_be_its(book: &Book<'_>, paid: &Paid<'_>, bill: &Standing<'_>) -> bool {
    paid.is_free(book, bill) && looks_like(paid, paid.rest(), bill, bill.left())
}

impl Paid<'_> {
    /// Whether it is in the bill's currency and posted from 7 days before its date on.
    pub fn is_since(&self, bill: &Standing<'_>) -> bool {
        bill.due.amount.currency == self.payment.amount.currency
            && days_from(bill.due.on, self.payment.posted_on) >= -EARLY_DAYS
    }

    /// Whether nobody and nothing said what it, or its rest, is to this bill. The rest of one that
    /// an agent linked to a date of the item isn't offered for another date of it: a member who
    /// refused it would take off the agent's link too.
    pub fn is_free(&self, book: &Book<'_>, bill: &Standing<'_>) -> bool {
        let is_its = |&(id, by): &(BillId, Weight)| {
            id == bill.id() || id.item == bill.item.item && by < Weight::Member
        };
        self.rest() > 0
            && bill.takes_payments()
            && !book.is_refused(self.payment.transaction, bill.item.item)
            && !self.links.iter().any(is_its)
    }

    /// Whether it may be this bill's, or is filed in its category at another amount.
    pub fn is_shown_or_counted(&self, book: &Book<'_>, bill: &Standing<'_>) -> bool {
        let mut parts = self.payment.parts.iter();
        let category = bill.due.category;
        let is_filed = category.is_some() && parts.any(|part| part.category == category);
        may_be_its(book, self, bill) || is_filed && self.is_since(bill) && self.is_free(book, bill)
    }
}

/// Why `paid`, which may be this bill's, wasn't linked to it. `judged` says why it is linked to no
/// bill at all, `None` when it would be now.
pub(super) fn why(
    paid: &Paid<'_>,
    bill: &Standing<'_>,
    judged: impl FnOnce() -> Option<NotLinked>,
) -> NotLinked {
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
    match judged() {
        // By its amount alone it is judged for the dates near it, which this one may not be.
        Some(NotLinked::NoName) if bill.item.names.is_empty() => NotLinked::OutOfDays,
        Some(why) => why,
        None => NotLinked::NotMatchedYet,
    }
}
