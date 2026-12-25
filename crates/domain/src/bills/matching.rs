//! The one place that links a payment to a bill without being told (rule 4).

use std::collections::BTreeSet;

use jiff::civil::Date;

use super::SAME_AMOUNT_DAYS;
use super::book::{Book, Paid, Standing, days_from};
use super::may_be::NotLinked;
use super::names::BillName;
use super::types::{BillId, BillLink, BillPayment, BillsInput, DueDate, LinkBasis};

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
                closes: book.bills[&bill].due.is_approximate,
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

/// Whether coffer's own `link` to `payment` stands although something it rests on changed. `due` is
/// its bill, `None` once the plan has no such date, `names` are those its item has confirmed now, and
/// `others_minor` is what other payments are linked to the bill for.
///
/// This looks at the one link alone. Its payment paid this bill, so whether that is the nearest
/// date, whether another bill's name fits too and what else is open isn't asked again. So no other
/// link, and no order in which links are read, can take one from a bill that is paid.
///
/// A link by name stands while one of the names fits, and the amount could be the bill's: up to what
/// a name pays at most, or about the amount, or about what the others leave of it, where the biller
/// also sells other things. A link by amount stands while the payment is filed as the bill is. Of
/// another amount than its link, it is another payment.
#[must_use]
pub fn still_stands(
    link: &BillLink,
    payment: &BillPayment,
    due: Option<&DueDate>,
    names: &[BillName],
    others_minor: i128,
) -> bool {
    let is_same = link.transaction == payment.transaction
        && link.amount_minor == payment.amount.minor_units
        && due.is_none_or(|due| due.amount.currency == payment.amount.currency);
    if !is_same {
        return false;
    }
    let paid = i128::from(link.amount_minor);
    match link.basis {
        LinkBasis::Member | LinkBasis::Agent => true,
        LinkBasis::Exact => {
            due.is_some_and(|due| due.amount == payment.amount && is_filed_as(payment, due))
        }
        LinkBasis::Name => {
            let name = BillName::deciding(names, &payment.words);
            let Some(name) = name.filter(|_| !payment.words.is_typed()) else {
                return false;
            };
            due.is_none_or(|due| {
                let whole = i128::from(due.amount.minor_units);
                if name.sells_more() {
                    [whole, whole - others_minor].into_iter().any(|left| {
                        (left * ABOUT_PERCENT..=left * MOST_OF_REST_PERCENT).contains(&(paid * 100))
                    })
                } else {
                    paid * 100 <= whole * MOST_PERCENT
                }
            })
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
    let name = BillName::deciding(&item.names, &paid.payment.words);
    let sells_more = name.is_some_and(BillName::sells_more);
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
    is_filed_as(paid.payment, due)
}

fn is_filed_as(payment: &BillPayment, due: &DueDate) -> bool {
    let mut parts = payment.parts.iter();
    parts.all(|part| part.category.is_none() || part.category == due.category)
}

/// Whether any of it is filed in the bill's category or not filed yet.
pub(super) fn is_partly_in_category(paid: &Paid<'_>, due: &DueDate) -> bool {
    let mut parts = paid.payment.parts.iter();
    parts.any(|part| part.category.is_none() || part.category == due.category)
}
