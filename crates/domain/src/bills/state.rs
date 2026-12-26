//! Every bill's state on one day, the one answer that all readers share (design §8).

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::HELD_DAYS;
use super::asked::Asked;
use super::book::{Book, Closed, Standing, days_from};
use super::budgets::{BudgetSpending, spending};
use super::caution::{BillUnpaid, unpaid};
use super::may_be::Candidates;
use super::offers::Offers;
use super::todays::{ByTodaysRules, TakenFromBudgets};
use super::types::{BillId, BillLink, BillSaid, BillsInput, LinkNotCounted};
use crate::ids::{CategoryId, PlannedItemId, TransactionId};
use crate::money::Money;
use crate::plan::SettlementKind;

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
    /// The links that count, in a fixed order. Today's rules make none.
    pub payments: Vec<BillLink>,
    /// What paid it, by whichever rules.
    pub paid_by: Vec<PaidWith>,
    /// The payments that may be its own.
    pub may_be_paid_by: Candidates,
    pub by_todays_rules: ByTodaysRules,
}

/// What one payment paid of a bill, in the bill's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaidWith {
    pub transaction: TransactionId,
    pub posted_on: Date,
    pub amount_minor: i64,
}

impl Bill {
    /// Whether payments close it: they are all that it asks, or a part of it that its mark, or what
    /// was `said` of it, makes all.
    #[must_use]
    pub fn is_closed_by_payments(&self, said: Option<BillSaid>) -> bool {
        let is_all = self.is_approximate
            || said == Some(BillSaid::PaidInFull)
            || self.payments.iter().any(|link| link.closes);
        self.paid_minor > 0 && (is_all || self.paid_minor >= self.amount.minor_units)
    }

    /// How somebody's word closed it, when no payment did.
    #[must_use]
    pub fn closed_by_word(&self) -> Option<SettlementKind> {
        match self.state {
            BillState::Skipped => Some(SettlementKind::Skipped),
            BillState::Paid if self.paid_by.is_empty() => Some(SettlementKind::Paid),
            BillState::Paid | BillState::Open | BillState::ToCome => None,
        }
    }
}

/// Every bill from its item's `owed_from` on, and what follows from them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bills {
    by_id: BTreeMap<BillId, Bill>,
    unpaid: Vec<BillUnpaid>,
    spending: Vec<BudgetSpending>,
    not_counted: Vec<LinkNotCounted>,
    taken: TakenFromBudgets,
}

impl Bills {
    /// What today's rules say (step 7 of the design's plan), until [`Bills::new`] takes over in
    /// step 9. Of the bills it holds only those that these rules look at or that somebody
    /// settled: any other is still to come. They have no links and no cautions of their own, and
    /// say what bills take off budgets in [`Bills::taken`], so the other answers are empty.
    pub(crate) fn by_todays_rules(
        bills: impl IntoIterator<Item = Bill>,
        taken: TakenFromBudgets,
    ) -> Self {
        Self {
            by_id: bills.into_iter().map(|bill| (bill.id, bill)).collect(),
            unpaid: Vec::new(),
            spending: Vec::new(),
            not_counted: Vec::new(),
            taken,
        }
    }

    /// Reads the links as they are. It makes none: [`judge_payments`](super::judge_payments)
    /// does.
    #[must_use]
    pub fn new(input: &BillsInput) -> Self {
        let book = Book::new(input);
        let seen = seen_until(&book);
        let mut offers = Offers::new(&book);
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
                let bill = read(&mut offers, standing, input.day, is_seen, lent);
                (standing.id(), bill)
            })
            .collect();
        let unpaid = unpaid(&mut offers, &by_id, input.day);
        let spending = spending(&book, Asked::new(&offers, &by_id));
        Self {
            by_id,
            unpaid,
            spending,
            not_counted: book.not_counted,
            taken: TakenFromBudgets::default(),
        }
    }

    /// The bills of `item`, by date.
    pub fn of(&self, item: PlannedItemId) -> impl DoubleEndedIterator<Item = &Bill> {
        let on = |on| BillId { item, on };
        let dates = on(Date::MIN)..=on(Date::MAX);
        self.by_id.range(dates).map(|(_, bill)| bill)
    }

    /// What bills take off budgets by today's rules. Empty by the new ones, which say it in
    /// [`Bills::spending`].
    #[must_use]
    pub fn taken(&self) -> &TakenFromBudgets {
        &self.taken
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

fn read(
    offers: &mut Offers<'_, '_>,
    bill: &Standing<'_>,
    day: Date,
    is_seen: bool,
    lent: i128,
) -> Bill {
    let book = offers.book;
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
    let paid_by = bill.links.iter().filter_map(|link| {
        Some(PaidWith {
            transaction: link.transaction,
            posted_on: book.payment(link.transaction)?.payment.posted_on,
            amount_minor: link.amount_minor,
        })
    });
    Bill {
        paid_by: paid_by.collect(),
        by_todays_rules: ByTodaysRules::default(),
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
        may_be_paid_by: offers.of(&[bill]),
    }
}

/// Amounts are added up in `i128`. A sum past `i64` is beyond any household's money, and is
/// shown as the most there is.
pub(super) fn to_minor(amount: i128) -> i64 {
    i64::try_from(amount).unwrap_or(if amount < 0 { i64::MIN } else { i64::MAX })
}
