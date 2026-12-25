//! The one place that links a payment to a bill without being told (rule 4).

use std::collections::BTreeSet;

use jiff::civil::Date;

use super::SAME_AMOUNT_DAYS;
use super::book::{Book, Paid, Standing, days_from};
use super::may_be::NotLinked;
use super::names::BillName;
use super::types::{BillId, BillLink, BillsInput, DueDate, LinkBasis};

/// From this percentage of what is left of a date a payment is about that amount. That chooses
/// between dates, and is asked of a biller who sells other things. It closes nothing.
const ABOUT_PERCENT: i128 = 90;
/// Up to this percentage of a bill nobody paid any of yet, a confirmed name pays it.
const MOST_PERCENT: i128 = 200;
/// From this percentage of an approximate bill a confirmed name pays it. Less is more likely a fee
/// or a trial, and would close the whole bill.
const LEAST_APPROXIMATE_PERCENT: i128 = 25;
/// Up to this percentage of what is left, a confirmed name pays the rest of a bill paid in part,
/// and one whose biller sells other things pays a bill.
const MOST_OF_REST_PERCENT: i128 = 110;

/// The links to add to those of `input`. Added to them, a second call answers none.
///
/// A link is never moved or taken back here: whoever changes what one rests on leaves it out of
/// `input`, and it is judged again.
#[must_use]
pub fn match_payments(input: &BillsInput) -> Vec<BillLink> {
    let mut book = Book::new(input);
    let mut made: Vec<BillLink> = Vec::new();
    loop {
        let before = made.len();
        for at in 0..book.payments.len() {
            let paid = &book.payments[at];
            let payment = paid.payment;
            if payment.may_be_duplicate || paid.is_linked() {
                continue;
            }
            let Ok((bill, basis)) = judge(&book, paid) else {
                continue;
            };
            let link = BillLink {
                transaction: payment.transaction,
                bill,
                amount_minor: payment.amount.minor_units,
                basis,
            };
            // It is judged for open bills in its currency only, so it counts.
            book.add(&link, at);
            made.push(link);
        }
        // A link closes a bill, which can leave one bill for a payment that had two.
        if made.len() == before {
            return made;
        }
    }
}

/// The bill `paid` pays, or why coffer doesn't say so. A payment with a confirmed name is never
/// another item's by its amount.
pub(super) fn judge(book: &Book<'_>, paid: &Paid<'_>) -> Result<(BillId, LinkBasis), NotLinked> {
    let transaction = paid.payment.transaction;
    let is_refused = |item| book.is_refused(transaction, item);
    if paid.named.iter().all(|item| is_refused(item.item)) {
        by_amount(book, paid).map(|bill| (bill, LinkBasis::Exact))
    } else {
        by_name(book, paid).map(|bill| (bill, LinkBasis::Name))
    }
}

fn by_name(book: &Book<'_>, paid: &Paid<'_>) -> Result<BillId, NotLinked> {
    if paid.named.iter().any(|item| item.matching_failed) {
        return Err(NotLinked::NotMatchedYet);
    }
    // Only a name the bank sent says whose it is.
    if paid.payment.words.is_typed() {
        return Err(NotLinked::NoName);
    }
    let open: Vec<&Standing<'_>> = paid
        .named
        .iter()
        .filter(|item| !book.is_refused(paid.payment.transaction, item.item))
        .flat_map(|item| book.of_item(item.item))
        .filter(|bill| bill.takes_payments())
        .filter(|bill| bill.due.amount.currency == paid.payment.amount.currency)
        .collect();
    let near = || {
        open.iter()
            .copied()
            .filter(|b| b.is_near(paid.payment.posted_on))
    };
    let [item] = paid.named[..] else {
        let exact: Vec<_> = near().filter(|bill| bill.left() == paid.amount()).collect();
        let bill = nearest(paid, exact.iter().copied()).ok_or(NotLinked::SeveralBills)?;
        let is_one = exact.iter().all(|other| other.item.item == bill.item.item);
        return is_one.then(|| bill.id()).ok_or(NotLinked::SeveralBills);
    };
    let words = &paid.payment.words;
    // Beside a member's name an agent's says nothing. Of those that count, one that says all its
    // payments are the bill's holds, whatever another says.
    let fitting = || item.names.iter().filter(|name| name.fits(words));
    let is_said_by_member = fitting().any(BillName::is_a_members);
    let mut counting = fitting()
        .filter(|name| name.is_a_members() == is_said_by_member)
        .peekable();
    let sells_more = counting.peek().is_some() && counting.all(BillName::sells_more);
    let mut among: Vec<_> = near().collect();
    if among.is_empty() && !sells_more {
        let due = |bill: &&Standing<'_>| bill.due.on <= paid.payment.posted_on;
        among.extend(open.iter().copied().find(due));
    }
    if among.is_empty() {
        return Err(NotLinked::OutOfDays);
    }
    let fits = among.iter().filter_map(|bill| {
        let fit = fit(paid, bill, sells_more)?;
        Some(((fit, nearness(paid, bill)), bill.id()))
    });
    let best = fits.min_by_key(|(order, _)| *order).map(|(_, bill)| bill);
    best.ok_or(if sells_more {
        NotLinked::AlsoSells
    } else {
        NotLinked::AmountDiffers
    })
}

/// How well a payment fits what is left of a date, the best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    ToTheCent,
    /// From a tenth less than it to the most a name may pay.
    About,
    /// Of an approximate bill, all of it.
    PaysAPart,
}

/// `None` when it is too much, too little for an approximate bill, or a part that a biller who
/// also sells other things isn't linked for.
fn fit(paid: &Paid<'_>, bill: &Standing<'_>, sells_more: bool) -> Option<Fit> {
    let most = if sells_more || bill.paid_minor > 0 {
        MOST_OF_REST_PERCENT
    } else {
        MOST_PERCENT
    };
    let (percent, left) = (paid.amount() * 100, bill.left());
    if paid.amount() == left {
        Some(Fit::ToTheCent)
    } else if percent > left * most
        || bill.due.is_approximate && percent < left * LEAST_APPROXIMATE_PERCENT
    {
        None
    } else if percent >= left * ABOUT_PERCENT {
        Some(Fit::About)
    } else {
        (!sells_more).then_some(Fit::PaysAPart)
    }
}

fn by_amount(book: &Book<'_>, paid: &Paid<'_>) -> Result<BillId, NotLinked> {
    let transaction = paid.payment.transaction;
    let posted_on = paid.payment.posted_on;
    let alike = || {
        book.of_amount(paid.payment.amount)
            .filter(|bill| !bill.is_outside())
            .filter(|bill| days_from(bill.due.on, posted_on).abs() <= SAME_AMOUNT_DAYS)
            .filter(|bill| is_partly_in_category(paid, bill.due))
            .filter(|bill| !book.is_refused(transaction, bill.item.item))
    };
    let items: BTreeSet<_> = alike().map(|bill| bill.item.item).collect();
    if items.len() > 1 {
        return Err(NotLinked::SeveralBills);
    }
    let open = alike()
        .filter(|bill| is_in_category(paid, bill.due))
        // That it is exactly what was only about to be paid says nothing.
        .filter(|bill| !bill.due.is_approximate)
        // One paid in part is owed only its rest, which is asked about.
        .filter(|bill| bill.takes_payments() && bill.left() == paid.amount())
        .filter(|bill| bill.is_near(posted_on));
    let bill = nearest(paid, open).ok_or(NotLinked::OutOfDays)?;
    if !bill.item.names.is_empty() {
        return Err(NotLinked::NoName);
    }
    if bill.item.matching_failed {
        return Err(NotLinked::NotMatchedYet);
    }
    Ok(bill.id())
}

/// The nearest date, a day early counting as two days late, and the older of two as near.
fn nearest<'b, 'a: 'b>(
    paid: &Paid<'_>,
    bills: impl Iterator<Item = &'b Standing<'a>>,
) -> Option<&'b Standing<'a>> {
    bills.min_by_key(|bill| nearness(paid, bill))
}

fn nearness(paid: &Paid<'_>, bill: &Standing<'_>) -> (i64, Date) {
    let late = days_from(bill.due.on, paid.payment.posted_on);
    (if late < 0 { -2 * late } else { late }, bill.due.on)
}

/// Whether all of it is filed in the bill's category or not filed yet.
pub(super) fn is_in_category(paid: &Paid<'_>, due: &DueDate) -> bool {
    let mut parts = paid.payment.parts.iter();
    parts.all(|part| part.category.is_none() || part.category == due.category)
}

/// Whether any of it is filed in the bill's category or not filed yet.
pub(super) fn is_partly_in_category(paid: &Paid<'_>, due: &DueDate) -> bool {
    let mut parts = paid.payment.parts.iter();
    parts.any(|part| part.category.is_none() || part.category == due.category)
}
