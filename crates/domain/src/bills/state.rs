//! Every bill's state on one day, the one answer that all readers share (design §8).

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::HELD_DAYS;
use super::book::{Book, Closed, Standing, days_from};
use super::budgets::{BudgetSpending, spending};
use super::caution::{BillUnpaid, unpaid};
use super::may_be::{Candidates, candidates};
use super::types::{BillId, BillLink, BillSaid, BillsInput, LinkNotCounted};
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::Money;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillState {
    ToCome,
    Open,
    Paid,
    Skipped,
}

/// One date of an item, on the day asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bill {
    pub id: BillId,
    pub state: BillState,
    pub amount: Money,
    pub category: Option<CategoryId>,
    /// Its amount is only about what will be paid, so one payment pays it whole.
    pub is_approximate: bool,
    /// What its payments paid, which may be more than its amount, or less when it is approximate
    /// or somebody's word closed it.
    pub paid_minor: i64,
    /// What is left to pay: 0 once it is paid or skipped.
    pub left_minor: i64,
    /// Whether money is held for it. One can be held with nothing left to hold, when a cover
    /// took all of it.
    pub is_held: bool,
    /// What is held: what is left, less what a cover took. 0 when it isn't held.
    pub held_minor: i64,
    /// Somebody said it is still owed, so it isn't asked about again.
    pub is_said_owed: bool,
    /// The links that count, in a fixed order.
    pub payments: Vec<BillLink>,
    /// The payments that may be its own.
    pub may_be_paid_by: Candidates,
}

/// Every bill from its item's `owed_from` on, and what follows from them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bills {
    by_id: BTreeMap<BillId, Bill>,
    unpaid: Vec<BillUnpaid>,
    spending: Vec<BudgetSpending>,
    not_counted: Vec<LinkNotCounted>,
}

impl Bills {
    /// Reads the links as they are. It makes none: [`match_payments`](super::match_payments)
    /// does.
    #[must_use]
    pub fn new(input: &BillsInput) -> Self {
        let book = Book::new(input);
        let seen = seen_until(&book);
        let mut lent: BTreeMap<BillId, i128> = BTreeMap::new();
        for one in &input.lent {
            *lent.entry(one.bill).or_default() += i128::from(one.amount_minor.max(0));
        }
        let by_id: BTreeMap<BillId, Bill> = book
            .bills
            .values()
            .map(|standing| {
                let lent = lent.get(&standing.id()).copied().unwrap_or(0);
                let is_seen = seen.get(&standing.item.item) > Some(&standing.due.on);
                let bill = read(&book, standing, input.day, is_seen, lent);
                (standing.id(), bill)
            })
            .collect();
        let unpaid = unpaid(&book, &by_id, input.day);
        let spending = spending(&book, &by_id);
        Self {
            by_id,
            unpaid,
            spending,
            not_counted: book.not_counted,
        }
    }

    /// Every bill, by item and then date.
    pub fn iter(&self) -> impl Iterator<Item = &Bill> {
        self.by_id.values()
    }

    #[must_use]
    pub fn get(&self, id: BillId) -> Option<&Bill> {
        self.by_id.get(&id)
    }

    /// The first day from which `item` can stop being approximate, asked for from `from` on: the
    /// first of that month, or of the one after the last bill that is paid only because it is
    /// approximate. So what was paid stays paid.
    #[must_use]
    pub fn exact_from(&self, item: PlannedItemId, from: Date) -> Date {
        let from = from.first_of_month();
        let mut closed = self.by_id.values().filter(|bill| {
            let is_less = (1..bill.amount.minor_units).contains(&bill.paid_minor);
            bill.id.item == item && bill.is_approximate && is_less
        });
        // Bills are in the order of their dates.
        let last = closed.next_back().map(|bill| bill.id.on.last_of_month());
        let after = last.and_then(|last| last.tomorrow().ok());
        after.map_or(from, |after| after.max(from))
    }

    /// The caution of each item that has one.
    #[must_use]
    pub fn unpaid(&self) -> &[BillUnpaid] {
        &self.unpaid
    }

    /// What each payment takes off its categories' budgets.
    #[must_use]
    pub fn spending(&self) -> &[BudgetSpending] {
        &self.spending
    }

    /// The links that count for nothing, and why. One to a date before its item's `owed_from`
    /// isn't among them: it paid a bill that is history.
    #[must_use]
    pub fn links_not_counted(&self) -> &[LinkNotCounted] {
        &self.not_counted
    }
}

/// For each item, its latest date paid by a payment with one of its names: a date before it that
/// is still open was missed, since coffer does see this biller's payments (rule 2).
fn seen_until(book: &Book<'_>) -> BTreeMap<PlannedItemId, Date> {
    let mut seen = BTreeMap::new();
    // By date within an item, so the last insert is the latest.
    for (id, bill) in &book.bills {
        let is_named = |link: &BillLink| {
            let paid = book.payment(link.transaction);
            paid.is_some_and(|paid| paid.has_name_of(id.item))
        };
        if bill.links.iter().any(is_named) {
            seen.insert(id.item, id.on);
        }
    }
    seen
}

fn read(book: &Book<'_>, bill: &Standing<'_>, day: Date, is_seen: bool, lent: i128) -> Bill {
    let age = days_from(bill.due.on, day);
    let state = match bill.closed() {
        Some(Closed::Paid) => BillState::Paid,
        Some(Closed::Skipped) => BillState::Skipped,
        None if age < 0 => BillState::ToCome,
        // It counts until its day and is never asked about after it.
        None if bill.is_outside() && age > 0 => BillState::Paid,
        None => BillState::Open,
    };
    let is_said_owed = bill.said == Some(BillSaid::StillOwed);
    let is_held = match state {
        BillState::ToCome => true,
        BillState::Open => age < HELD_DAYS || is_said_owed || is_seen || bill.item.matching_failed,
        BillState::Paid | BillState::Skipped => false,
    };
    let is_unpaid = matches!(state, BillState::ToCome | BillState::Open);
    let unpaid = if is_unpaid { bill.left() } else { 0 };
    let held = if is_held { (unpaid - lent).max(0) } else { 0 };
    Bill {
        id: bill.id(),
        state,
        amount: bill.due.amount,
        category: bill.due.category,
        is_approximate: bill.due.is_approximate,
        paid_minor: to_minor(bill.paid_minor),
        left_minor: to_minor(unpaid),
        is_held,
        held_minor: to_minor(held),
        is_said_owed,
        payments: bill.links.clone(),
        may_be_paid_by: candidates(book, &[bill]),
    }
}

/// Amounts are added up in `i128`. A sum past `i64` is beyond any household's money, and is
/// shown as the most there is.
pub(super) fn to_minor(amount: i128) -> i64 {
    i64::try_from(amount).unwrap_or(if amount < 0 { i64::MIN } else { i64::MAX })
}
