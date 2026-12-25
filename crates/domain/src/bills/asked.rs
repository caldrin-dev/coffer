//! The payments in question: those that may be a held bill's, for rule 7 (`budgets`). Like
//! [`Offers`], it looks only where they can be.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::book::{Book, Paid, Standing};
use super::may_be::may_be_its;
use super::offers::{Filing, Offers, Own, about, entry};
use super::shelf::ByAmount;
use super::state::Bill;
use super::types::BillId;
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::Currency;

/// The spending of one category in one month, by the month's first day.
pub(super) type Pool = (Option<CategoryId>, Currency, Date);

pub(super) fn pool(paid: &Paid<'_>, category: Option<CategoryId>) -> Pool {
    let payment = paid.payment;
    let month = payment.posted_on.first_of_month();
    (category, payment.amount.currency, month)
}

fn pools<'p>(paid: &'p Paid<'_>) -> impl Iterator<Item = Pool> + 'p {
    let parts = paid.payment.parts.iter();
    parts.map(|part| pool(paid, part.category))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Asked {
    /// For the place of each, the least that a held bill it may be still holds.
    pub least_held: BTreeMap<usize, i128>,
    /// How many held bills those of each pool may be.
    pub bills_in: BTreeMap<Pool, usize>,
}

/// A held bill that takes payments, with the place from which they may be its own.
struct HeldBill<'b, 'a> {
    bill: &'b Standing<'a>,
    held: i128,
    since: usize,
}

impl HeldBill<'_, '_> {
    fn currency(&self) -> Currency {
        self.bill.due.amount.currency
    }

    /// Those of its item's payments that a member linked in part, which may be its own.
    fn linked<'o>(
        &'o self,
        book: &'o Book<'_>,
        own: Option<&'o Own>,
    ) -> impl Iterator<Item = usize> {
        let linked = own.into_iter().flat_map(|own| &own.linked).copied();
        linked.filter(|at| may_be_its(book, &book.payments[*at], self.bill))
    }
}

impl Asked {
    pub fn new(offers: &Offers<'_, '_>, bills: &BTreeMap<BillId, Bill>) -> Self {
        let book = offers.book;
        let mut held = Vec::new();
        for bill in bills.values().filter(|bill| bill.is_held) {
            let standing = &book.bills[&bill.id];
            if standing.takes_payments() {
                held.push(HeldBill {
                    bill: standing,
                    held: i128::from(bill.held_minor),
                    since: book.first_since(standing),
                });
            }
        }
        held.sort_by_key(|one| one.held);
        Self {
            least_held: least_held(offers, &held),
            bills_in: bills_in(offers, &held),
        }
    }
}

/// `held` begin with the one that holds least, so each payment is that of the first it may be and is
/// not looked at again.
fn least_held(offers: &Offers<'_, '_>, held: &[HeldBill<'_, '_>]) -> BTreeMap<usize, i128> {
    let book = offers.book;
    let mut least = BTreeMap::new();
    let filings = offers.shelves.filings.iter();
    let mut left: Vec<ByAmount> = filings.map(|one| one.shelf.by_amount.clone()).collect();
    // From where on the named payments of each item are done.
    let mut done: BTreeMap<(PlannedItemId, Currency), usize> = BTreeMap::new();
    for one in held {
        let (item, currency) = (one.bill.item.item, one.currency());
        let amounts = about(one.bill.left());
        for filing in offers.shelves.partly_in(currency, one.bill.due.category) {
            let left = &mut left[filing];
            let mut ranks = left.ranks(&amounts);
            while let Some(rank) = left.first(ranks.clone(), one.since) {
                let at = left.place(rank);
                if may_be_its(book, &book.payments[at], one.bill) {
                    least.entry(at).or_insert(one.held);
                    left.remove(rank);
                }
                ranks.start = rank + 1;
            }
        }
        let own = offers.own(item);
        if let Some(named) = own.and_then(|own| own.named.get(&currency)) {
            let done = done.entry((item, currency)).or_insert(usize::MAX);
            for &at in named.since(one.since).iter().take_while(|at| *at < done) {
                least.entry(at).or_insert(one.held);
            }
            *done = one.since.min(*done);
        }
        for at in one.linked(book, own) {
            least.entry(at).or_insert(one.held);
        }
    }
    least
}

/// The payments of one filing in one month.
struct Month {
    first_day: Date,
    by_amount: ByAmount,
}

fn months(book: &Book<'_>, filing: &Filing) -> Vec<Month> {
    let day = |at: &usize| book.payments[*at].payment.posted_on.first_of_month();
    let places = filing.shelf.since(0);
    let months = places.chunk_by(|one, other| day(one) == day(other));
    let month = |places: &[usize]| {
        let rest = |&at: &usize| (entry(book, at).0, at);
        Month {
            first_day: day(&places[0]),
            by_amount: ByAmount::new(places.iter().map(rest).collect()),
        }
    };
    months.map(month).collect()
}

/// Bills of one item that differ only in their dates are asked about at once: those that may be paid
/// from a pool are the ones no later than the last payment there that may be theirs.
fn bills_in(offers: &Offers<'_, '_>, held: &[HeldBill<'_, '_>]) -> BTreeMap<Pool, usize> {
    let book = offers.book;
    let filings = &offers.shelves.filings;
    let months: Vec<Vec<Month>> = filings.iter().map(|one| months(book, one)).collect();
    let mut alike: BTreeMap<_, Vec<&HeldBill<'_, '_>>> = BTreeMap::new();
    for one in held {
        let bill = one.bill;
        let kind = (
            bill.item.item,
            one.currency(),
            bill.due.category,
            bill.left(),
        );
        alike.entry(kind).or_default().push(one);
    }
    let mut named: BTreeMap<(PlannedItemId, Currency), BTreeMap<Pool, usize>> = BTreeMap::new();
    let mut bills_in: BTreeMap<Pool, usize> = BTreeMap::new();
    for ((item, currency, category, left), mut bills) in alike {
        bills.sort_by_key(|one| one.since);
        let own = offers.own(item);
        let by_name = named.entry((item, currency)).or_insert_with(|| {
            let named = own.and_then(|own| own.named.get(&currency));
            let places = named.into_iter().flat_map(|named| named.since(0));
            // In the order of their places, so the last insert is the latest.
            places
                .flat_map(|&at| pools(&book.payments[at]).map(move |pool| (pool, at)))
                .collect()
        });
        let mut last = by_name.clone();
        let amounts = about(left);
        let is_said = |at: &usize| own.is_some_and(|own| own.said.contains(at));
        for filing in offers.shelves.partly_in(currency, category) {
            for month in &months[filing] {
                let ranks = month.by_amount.ranks(&amounts);
                let mut latest = month.by_amount.latest(ranks.clone());
                if latest.as_ref().is_some_and(is_said) {
                    let places = ranks.map(|rank| month.by_amount.place(rank));
                    latest = places.filter(|at| !is_said(at)).max();
                }
                let Some(latest) = latest else {
                    continue;
                };
                for &category in &filings[filing].categories {
                    let known = last.entry((category, currency, month.first_day));
                    let known = known.or_insert(latest);
                    *known = latest.max(*known);
                }
            }
        }
        for (pool, last) in &last {
            let count = bills.partition_point(|one| one.since <= *last);
            if count > 0 {
                *bills_in.entry(*pool).or_default() += count;
            }
        }
        for one in bills {
            let linked = one.linked(book, own);
            let more: BTreeSet<Pool> = linked.flat_map(|at| pools(&book.payments[at])).collect();
            let is_known = |pool: &Pool| last.get(pool).is_some_and(|last| one.since <= *last);
            for pool in more.into_iter().filter(|pool| !is_known(pool)) {
                *bills_in.entry(pool).or_default() += 1;
            }
        }
    }
    bills_in
}
