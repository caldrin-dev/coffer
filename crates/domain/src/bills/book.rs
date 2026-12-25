//! What is paid of each bill and whether that, or somebody's word, closes it. Matching and
//! [`Bills`](super::Bills) both read this, so they can't disagree about which bill is open.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::names::BillName;
use super::types::{
    BillId, BillItem, BillLink, BillPayment, BillSaid, BillsInput, DueDate, LinkNotCounted, Weight,
    WhyNotCounted,
};
use super::{EARLY_DAYS, LATE_DAYS};
use crate::ids::{CategoryId, PlannedItemId, TransactionId};
use crate::money::{Currency, Money};

/// How many days `later` is after `on`, negative when it is before.
pub(super) fn days_from(on: Date, later: Date) -> i64 {
    on.duration_until(later).as_hours() / 24
}

/// How a bill was closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Closed {
    Paid,
    Skipped,
}

/// One bill as the links and answers leave it.
pub(super) struct Standing<'a> {
    pub item: &'a BillItem,
    pub due: &'a DueDate,
    pub said: Option<BillSaid>,
    /// The links that count, for what they count.
    pub links: Vec<BillLink>,
    pub paid_minor: i128,
}

impl Standing<'_> {
    pub fn id(&self) -> BillId {
        BillId {
            item: self.item.item,
            on: self.due.on,
        }
    }

    pub fn amount(&self) -> i128 {
        i128::from(self.due.amount.minor_units)
    }

    /// Nobody can see its payment here.
    pub fn is_outside(&self) -> bool {
        let from = self.item.paid_outside_from;
        from.is_some_and(|from| self.due.on >= from) && self.said != Some(BillSaid::StillOwed)
    }

    /// Whether links or an answer closed it (rule 1).
    pub fn closed(&self) -> Option<Closed> {
        if self.is_paid_by(|_| true) {
            return Some(Closed::Paid);
        }
        match self.said? {
            BillSaid::PaidAnotherWay => Some(Closed::Paid),
            BillSaid::Skipped => Some(Closed::Skipped),
            BillSaid::PaidInFull | BillSaid::StillOwed => None,
        }
    }

    /// Whether those of its links that `counts` says would close it alone.
    pub fn is_paid_by(&self, counts: impl Fn(&BillLink) -> bool) -> bool {
        let links = || self.links.iter().filter(|link| counts(link));
        let paid: i128 = links().map(|link| i128::from(link.amount_minor)).sum();
        let is_all = self.due.is_approximate
            || self.said == Some(BillSaid::PaidInFull)
            || links().any(|link| link.closes);
        is_all && paid > 0 || paid >= self.amount()
    }

    /// What is left to pay, 0 once closed.
    pub fn left(&self) -> i128 {
        match self.closed() {
            Some(_) => 0,
            None => self.amount() - self.paid_minor,
        }
    }

    /// Whether a payment can still be linked to it.
    pub fn takes_payments(&self) -> bool {
        self.closed().is_none() && !self.is_outside()
    }

    /// Whether a payment of that day is in the days in which coffer links by itself.
    pub fn is_near(&self, posted_on: Date) -> bool {
        (-EARLY_DAYS..=LATE_DAYS).contains(&days_from(self.due.on, posted_on))
    }
}

/// A payment that counts, with the items whose name it has.
pub(super) struct Paid<'a> {
    pub payment: &'a BillPayment,
    pub named: Vec<&'a BillItem>,
    /// What it is linked to, and by whose word.
    pub links: Vec<(BillId, Weight)>,
    linked_minor: i128,
}

impl Paid<'_> {
    pub fn amount(&self) -> i128 {
        i128::from(self.payment.amount.minor_units)
    }

    /// What of it is linked to nothing.
    pub fn rest(&self) -> i128 {
        self.amount() - self.linked_minor
    }

    pub fn is_linked(&self) -> bool {
        !self.links.is_empty()
    }

    pub fn has_name_of(&self, item: PlannedItemId) -> bool {
        self.named.iter().any(|named| named.item == item)
    }
}

pub(super) struct Book<'a> {
    pub bills: BTreeMap<BillId, Standing<'a>>,
    /// The oldest first.
    pub payments: Vec<Paid<'a>>,
    /// The links that count for nothing, the heaviest word first.
    pub not_counted: Vec<LinkNotCounted>,
    /// Dates that owe nothing any more. What paid one stays linked to it.
    history: BTreeSet<BillId>,
    /// The heaviest word that refused each payment for an item.
    refused: BTreeMap<(TransactionId, PlannedItemId), Weight>,
    /// The place of each payment in `payments`.
    places: BTreeMap<TransactionId, usize>,
    by_amount: BTreeMap<(Currency, i64), Vec<BillId>>,
    /// The places of the payments that have an item's name, the oldest first.
    by_item: BTreeMap<PlannedItemId, Vec<usize>>,
    /// The same for those with a part in a category, or with one that nobody filed.
    by_category: BTreeMap<Option<CategoryId>, Vec<usize>>,
}

impl<'a> Book<'a> {
    pub fn new(input: &'a BillsInput) -> Self {
        Self::since(input, |item| item.owed_from)
    }

    /// Reads each item's dates from the day that `first` gives.
    pub fn since(input: &'a BillsInput, first: impl Fn(&BillItem) -> Date) -> Self {
        let answers: BTreeMap<_, _> = input.answers.iter().map(|a| (a.bill, a.said)).collect();
        let mut book = Self {
            bills: BTreeMap::new(),
            payments: payments(input),
            not_counted: Vec::new(),
            history: BTreeSet::new(),
            refused: BTreeMap::new(),
            places: BTreeMap::new(),
            by_amount: BTreeMap::new(),
            by_item: BTreeMap::new(),
            by_category: BTreeMap::new(),
        };
        for item in &input.items {
            let first = first(item);
            for due in &item.dates {
                let id = BillId {
                    item: item.item,
                    on: due.on,
                };
                if due.on < first {
                    book.history.insert(id);
                    continue;
                }
                let standing = Standing {
                    item,
                    due,
                    said: answers.get(&id).copied(),
                    links: Vec::new(),
                    paid_minor: 0,
                };
                book.bills.insert(id, standing);
                let amount = (due.amount.currency, due.amount.minor_units);
                book.by_amount.entry(amount).or_default().push(id);
            }
        }
        for one in &input.refusals {
            let known = book.refused.entry((one.transaction, one.item));
            let known = known.or_insert(one.by);
            *known = one.by.max(*known);
        }
        book.index_payments();
        book.read_links(input);
        book
    }

    fn index_payments(&mut self) {
        for (at, paid) in self.payments.iter().enumerate() {
            self.places.insert(paid.payment.transaction, at);
            for item in &paid.named {
                self.by_item.entry(item.item).or_default().push(at);
            }
            for part in &paid.payment.parts {
                let places = self.by_category.entry(part.category).or_default();
                if places.last() != Some(&at) {
                    places.push(at);
                }
            }
        }
    }

    /// The links of a payment count for no more than it, the heaviest word first (rule 6).
    fn read_links(&mut self, input: &BillsInput) {
        let mut links = input.links.clone();
        links.sort_by_key(|link| {
            let weight = Reverse(link.basis.weight());
            (weight, link.bill, link.transaction, link.amount_minor)
        });
        for link in links {
            let why = match self.places.get(&link.transaction) {
                None => Some(WhyNotCounted::NoPayment),
                Some(&at) => self.why_not(&link, at).or_else(|| self.add(&link, at)),
            };
            if let Some(why) = why {
                self.not_counted.push(LinkNotCounted { link, why });
            }
        }
    }

    /// Why `link` is read as if it weren't there.
    fn why_not(&self, link: &BillLink, at: usize) -> Option<WhyNotCounted> {
        let weight = link.basis.weight();
        let refused = self.refused.get(&(link.transaction, link.bill.item));
        if refused.is_some_and(|by| *by > weight) {
            Some(WhyNotCounted::Refused)
        } else if self.payments[at].payment.may_be_duplicate && weight == Weight::Coffer {
            Some(WhyNotCounted::MayBeDuplicate)
        } else {
            None
        }
    }

    /// Counts `link` for what is left of the payment in place `at`, or says why it pays nothing.
    /// What it takes of the payment is no spending even then: somebody said what it was for.
    pub fn add(&mut self, link: &BillLink, at: usize) -> Option<WhyNotCounted> {
        let paid = &mut self.payments[at];
        let amount = i128::from(link.amount_minor).clamp(0, paid.rest());
        paid.linked_minor += amount;
        paid.links.push((link.bill, link.basis.weight()));
        // It is no more than the payment, so it fits.
        let amount_minor = i64::try_from(amount).unwrap_or(0);
        if amount_minor == 0 {
            return Some(WhyNotCounted::NothingLeft);
        }
        let Some(bill) = self.bills.get_mut(&link.bill) else {
            let is_history = self.history.contains(&link.bill);
            return (!is_history).then_some(WhyNotCounted::DateGone);
        };
        if bill.due.amount.currency != paid.payment.amount.currency {
            return Some(WhyNotCounted::OtherCurrency);
        }
        bill.paid_minor += amount;
        bill.links.push(BillLink {
            amount_minor,
            ..*link
        });
        None
    }

    pub fn is_refused(&self, transaction: TransactionId, item: PlannedItemId) -> bool {
        self.refused.contains_key(&(transaction, item))
    }

    pub fn payment(&self, transaction: TransactionId) -> Option<&Paid<'a>> {
        self.places.get(&transaction).map(|&at| &self.payments[at])
    }

    /// The bills of one item, the oldest first.
    pub fn of_item(&self, item: PlannedItemId) -> impl DoubleEndedIterator<Item = &Standing<'a>> {
        let day = |on| BillId { item, on };
        self.bills
            .range(day(Date::MIN)..=day(Date::MAX))
            .map(|(_, bill)| bill)
    }

    /// The bills of exactly this amount.
    pub fn of_amount(&self, amount: Money) -> impl Iterator<Item = &Standing<'a>> {
        let ids = self.by_amount.get(&(amount.currency, amount.minor_units));
        ids.into_iter().flatten().map(|id| &self.bills[id])
    }

    /// The places of the payments that have the item's name, from 7 days before the bill on.
    pub fn named_since(&self, bill: &Standing<'_>) -> &[usize] {
        self.those_since(bill, self.by_item.get(&bill.item.item))
    }

    /// The places of those with a part in `category`, from the same day on.
    pub fn filed_since(&self, category: Option<CategoryId>, bill: &Standing<'_>) -> &[usize] {
        self.those_since(bill, self.by_category.get(&category))
    }

    fn those_since<'b>(&self, bill: &Standing<'_>, places: Option<&'b Vec<usize>>) -> &'b [usize] {
        let places = places.map_or(&[][..], Vec::as_slice);
        let is_before =
            |&at: &usize| days_from(bill.due.on, self.payments[at].payment.posted_on) < -EARLY_DAYS;
        &places[places.partition_point(is_before)..]
    }
}

/// The payments of `input` that count by its day, the oldest first, with the items they name.
fn payments(input: &BillsInput) -> Vec<Paid<'_>> {
    // A name fits only a payment that has its first word.
    let mut by_word: BTreeMap<&str, Vec<(usize, &BillName)>> = BTreeMap::new();
    for (at, item) in input.items.iter().enumerate() {
        for name in &item.names {
            if let Some(word) = name.words().next() {
                by_word.entry(word).or_default().push((at, name));
            }
        }
    }
    let named = |payment: &BillPayment| -> Vec<&BillItem> {
        let words = payment.words.iter();
        let names = words.filter_map(|word| by_word.get(word)).flatten();
        let fits = names.filter(|(_, name)| name.fits(&payment.words));
        let items: BTreeSet<usize> = fits.map(|(at, _)| *at).collect();
        items.into_iter().map(|at| &input.items[at]).collect()
    };
    let payments = input.payments.iter();
    let mut payments: Vec<_> = payments
        .filter(|payment| payment.posted_on <= input.day)
        .map(|payment| Paid {
            payment,
            named: named(payment),
            links: Vec::new(),
            linked_minor: 0,
        })
        .collect();
    payments.sort_by_key(|paid| (paid.payment.posted_on, paid.payment.transaction));
    payments
}
