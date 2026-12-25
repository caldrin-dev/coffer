//! The one caution an item gets for its open bills (rule 3).

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::SAID_FROM_DAYS;
use super::book::days_from;
use super::may_be::Candidates;
use super::offers::Offers;
use super::state::{Bill, BillState, to_minor};
use super::types::BillId;
use crate::ids::PlannedItemId;
use crate::money::Currency;

/// What an item still owes. It is said once one of its open dates is 5 days old, and then counts
/// every date that is open, since one answer can close them all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillUnpaid {
    pub item: PlannedItemId,
    /// How many dates are open.
    pub dates: usize,
    pub first: Date,
    /// One for each currency its open dates are in.
    pub amounts: Vec<UnpaidAmount>,
    pub may_be_paid_by: Candidates,
}

/// What is unpaid in one currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnpaidAmount {
    pub currency: Currency,
    /// What is left to pay of the open dates.
    pub left_minor: i64,
    /// How much of that is held.
    pub held_minor: i64,
    /// How much of it belongs to dates that are no longer held. What covers took is in neither.
    pub no_longer_held_minor: i64,
}

pub(super) fn unpaid(
    offers: &mut Offers<'_, '_>,
    bills: &BTreeMap<BillId, Bill>,
    day: Date,
) -> Vec<BillUnpaid> {
    let mut open: BTreeMap<PlannedItemId, Vec<&Bill>> = BTreeMap::new();
    for bill in bills.values().filter(|bill| bill.state == BillState::Open) {
        open.entry(bill.id.item).or_default().push(bill);
    }
    let mut out = Vec::new();
    for (item, bills) in open {
        // The first is the oldest.
        let first = bills[0].id.on;
        if days_from(first, day) < SAID_FROM_DAYS {
            continue;
        }
        let book = offers.book;
        let standing = bills.iter().filter_map(|bill| book.bills.get(&bill.id));
        out.push(BillUnpaid {
            item,
            dates: bills.len(),
            first,
            amounts: amounts(&bills),
            may_be_paid_by: offers.of(&standing.collect::<Vec<_>>()),
        });
    }
    out
}

fn amounts(bills: &[&Bill]) -> Vec<UnpaidAmount> {
    let mut sums: BTreeMap<Currency, [i128; 3]> = BTreeMap::new();
    for bill in bills {
        let [left, held, no_longer] = sums.entry(bill.amount.currency).or_default();
        *left += i128::from(bill.left_minor);
        *held += i128::from(bill.held_minor);
        if !bill.is_held {
            *no_longer += i128::from(bill.left_minor);
        }
    }
    let sums = sums.into_iter();
    sums.map(|(currency, [left, held, no_longer])| UnpaidAmount {
        currency,
        left_minor: to_minor(left),
        held_minor: to_minor(held),
        no_longer_held_minor: to_minor(no_longer),
    })
    .collect()
}
