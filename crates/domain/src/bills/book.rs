//! What is paid of each bill and whether that, or somebody's word, closes it. Matching and
//! [`Bills`](super::Bills) both read this, so they can't disagree about which bill is open.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::types::{
    BillId, BillItem, BillLink, BillPayment, BillRefusal, BillSaid, BillsInput, DueDate, Weight,
};
use super::{CLOSING_PERCENT, EARLY_DAYS, LATE_DAYS};
use crate::ids::{PlannedItemId, TransactionId};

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
        if self.is_closed_by(self.paid_minor) {
            Some(Closed::Paid)
        } else {
            self.closed_by_word()
        }
    }

    fn is_closed_by(&self, paid_minor: i128) -> bool {
        paid_minor * 100 >= self.amount() * CLOSING_PERCENT
    }

    fn closed_by_word(&self) -> Option<Closed> {
        match self.said? {
            BillSaid::PaidAnotherWay => Some(Closed::Paid),
            BillSaid::PaidInFull => (self.paid_minor > 0).then_some(Closed::Paid),
            BillSaid::Skipped => Some(Closed::Skipped),
            BillSaid::StillOwed => None,
        }
    }

    /// What nobody paid of a bill that only an agent's links close, which they do from 90 %.
    pub fn left_out_by_agent(&self) -> i128 {
        let is_agents = |link: &&BillLink| link.basis.weight() == Weight::Agent;
        let by_agent = self.links.iter().filter(is_agents);
        let by_agent: i128 = by_agent.map(|link| i128::from(link.amount_minor)).sum();
        let is_agents_doing = self.is_closed_by(self.paid_minor)
            && !self.is_closed_by(self.paid_minor - by_agent)
            && self.closed_by_word().is_none();
        if is_agents_doing {
            (self.amount() - self.paid_minor).max(0)
        } else {
            0
        }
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
}

impl Paid<'_> {
    pub fn amount(&self) -> i128 {
        i128::from(self.payment.amount.minor_units)
    }

    pub fn has_name_of(&self, item: PlannedItemId) -> bool {
        self.named.iter().any(|named| named.item == item)
    }
}

pub(super) struct Book<'a> {
    pub bills: BTreeMap<BillId, Standing<'a>>,
    /// The oldest first.
    pub payments: Vec<Paid<'a>>,
    /// How much of each linked payment is linked.
    linked: BTreeMap<TransactionId, i128>,
    refused: BTreeSet<BillRefusal>,
}

impl<'a> Book<'a> {
    pub fn new(input: &'a BillsInput) -> Self {
        let answers: BTreeMap<_, _> = input.answers.iter().map(|a| (a.bill, a.said)).collect();
        let mut bills = BTreeMap::new();
        for item in &input.items {
            for due in item.dates.iter().filter(|due| due.on >= item.owed_from) {
                let mut standing = Standing {
                    item,
                    due,
                    said: None,
                    links: Vec::new(),
                    paid_minor: 0,
                };
                standing.said = answers.get(&standing.id()).copied();
                bills.insert(standing.id(), standing);
            }
        }
        let counts = |one: &&BillPayment| one.posted_on <= input.day && one.amount.minor_units > 0;
        let mut payments: Vec<Paid<'a>> = input
            .payments
            .iter()
            .filter(counts)
            .map(|payment| Paid {
                payment,
                named: input
                    .items
                    .iter()
                    .filter(|item| item.names.iter().any(|name| name.fits(&payment.words)))
                    .collect(),
            })
            .collect();
        payments.sort_by_key(|paid| (paid.payment.posted_on, paid.payment.transaction));
        let mut book = Self {
            bills,
            payments,
            linked: BTreeMap::new(),
            refused: input.refusals.iter().copied().collect(),
        };
        book.read_links(input);
        book
    }

    /// The links of a payment count for no more than it, the heaviest word first.
    fn read_links(&mut self, input: &BillsInput) {
        let by_id: BTreeMap<_, _> = self
            .payments
            .iter()
            .map(|paid| (paid.payment.transaction, paid.payment))
            .collect();
        let mut links: Vec<&BillLink> = input.links.iter().collect();
        links.sort_by_key(|link| (Reverse(link.basis.weight()), link.bill));
        for link in links {
            let Some(payment) = by_id.get(&link.transaction) else {
                continue;
            };
            if payment.may_be_duplicate && link.basis.weight() == Weight::Coffer {
                continue;
            }
            self.add(link, payment);
        }
    }

    /// Counts `link` for what is left of `payment`. A bill in another currency gets nothing from
    /// it, and stays open.
    pub fn add(&mut self, link: &BillLink, payment: &BillPayment) {
        let linked = self.linked.entry(link.transaction).or_default();
        let free = i128::from(payment.amount.minor_units) - *linked;
        let amount = i128::from(link.amount_minor).clamp(0, free);
        *linked += amount;
        let Some(bill) = self.bills.get_mut(&link.bill) else {
            return;
        };
        if let Ok(amount_minor) = i64::try_from(amount)
            && amount_minor > 0
            && bill.due.amount.currency == payment.amount.currency
        {
            bill.paid_minor += amount;
            bill.links.push(BillLink {
                amount_minor,
                ..*link
            });
        }
    }

    /// How much of it is linked, `None` when it is linked to nothing.
    pub fn linked(&self, transaction: TransactionId) -> Option<i128> {
        self.linked.get(&transaction).copied()
    }

    pub fn is_refused(&self, transaction: TransactionId, item: PlannedItemId) -> bool {
        self.refused.contains(&BillRefusal { transaction, item })
    }

    /// The bills of one item, the oldest first.
    pub fn of_item(&self, item: PlannedItemId) -> impl DoubleEndedIterator<Item = &Standing<'a>> {
        let day = |on| BillId { item, on };
        self.bills
            .range(day(Date::MIN)..=day(Date::MAX))
            .map(|(_, bill)| bill)
    }
}
