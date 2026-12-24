//! What each step of a random household may do to its bills, worked out from the step alone. Only the
//! rows and what the plan says of each date are read from coffer, never whether it takes a bill for
//! paid, or where it takes one to have gone.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillSaid, LinkBasis};
use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};
use coffer_domain::plan::{CalendarMonth, PlanItemType, PlanSpending};
use coffer_store::Store;
use jiff::civil::{Date, date};

type Links = BTreeMap<TransactionId, (i64, LinkBasis)>;

/// What was done to the household.
#[derive(Debug, Clone, Copy)]
pub(super) enum Step {
    /// A payment came, or a request was made that nothing was to come of.
    Nothing,
    /// The plan of an item changed.
    Changed,
    /// A member linked a payment to a bill.
    Linked {
        payment: TransactionId,
        at: usize,
        on: Date,
        amount_minor: i64,
    },
    Merged {
        gone: TransactionId,
        kept: TransactionId,
    },
    Answered {
        at: usize,
        on: Date,
        said: BillSaid,
    },
    /// November was settled, or no longer is.
    Settled {
        at: usize,
        said: Option<BillSaid>,
    },
}

/// A payment as the steps so far left it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Payment {
    pub id: TransactionId,
    pub amount_minor: i64,
    pub category: CategoryId,
    /// Somebody filed it to another category than that of the bill it pays, and since then an item
    /// was always paused, which puts off what comes of that.
    pub is_filed_elsewhere: bool,
}

/// A bill, or what is left on a day that has none any more.
#[derive(Debug, Clone, Default)]
struct Bill {
    links: Links,
    said: Option<BillSaid>,
    /// What it costs: `None` on a day without a bill, unless what it was paid at is kept there.
    amount: Option<i64>,
}

impl Bill {
    fn paid_minor(&self) -> i64 {
        self.links.values().map(|(paid, _)| paid).sum()
    }

    fn is_paid(&self) -> bool {
        let is_whole = self.amount.is_some_and(|all| self.paid_minor() >= all);
        is_whole
            || match self.said {
                Some(BillSaid::PaidAnotherWay) => true,
                Some(BillSaid::PaidInFull) => self.paid_minor() > 0,
                Some(BillSaid::Skipped | BillSaid::StillOwed) | None => false,
            }
    }

    fn is_closed(&self) -> bool {
        self.is_paid() || self.said == Some(BillSaid::Skipped)
    }

    /// The links that a person made.
    fn somebodys(&self) -> Links {
        let links = self.links.iter().filter(|(_, (_, by))| is_somebodys(*by));
        links.map(|(payment, link)| (*payment, *link)).collect()
    }
}

fn is_somebodys(basis: LinkBasis) -> bool {
    matches!(basis, LinkBasis::Member | LinkBasis::Agent)
}

/// The rows of one item, and what its plan says of each date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Item {
    pub is_one_off: bool,
    pub is_active: bool,
    is_named: bool,
    planned: BTreeMap<Date, i64>,
    /// The category of each month, by its first day.
    categories: BTreeMap<Date, CategoryId>,
    links: BTreeMap<Date, Links>,
    said: BTreeMap<Date, BillSaid>,
    kept: BTreeMap<Date, i64>,
}

impl Item {
    pub async fn read(store: &Store, item: PlannedItemId) -> Self {
        let mut tx = store.begin_read().await.unwrap();
        let this_month = CalendarMonth::of(date(2026, 11, 15)).unwrap();
        let stored = tx.item_bills(item, this_month).await.unwrap();
        let is_one_off = stored.item.schedule.item_type() == PlanItemType::OneOff;
        let first = if is_one_off {
            date(2026, 1, 1)
        } else {
            stored.item.owed_from
        };
        let (mut planned, mut categories) = (BTreeMap::new(), BTreeMap::new());
        let mut month = CalendarMonth::of(first).unwrap();
        while month.first_day() < date(2027, 9, 1) {
            let values = stored.item.values_in(month);
            categories.insert(month.first_day(), values.category);
            if is_one_off || values.spending == Some(PlanSpending::Bill) {
                let days = stored.item.schedules.occurrences_in(month).into_iter();
                planned.extend(days.map(|on| (on, values.amount.minor_units)));
            }
            month = month.next();
        }
        let mut links: BTreeMap<Date, Links> = BTreeMap::new();
        for one in &stored.records.payments {
            let link = (one.amount_minor, one.made_by.basis());
            let of_day = links.entry(one.bill.on).or_default();
            of_day.insert(one.transaction, link);
        }
        let said = stored.records.answers.iter();
        let kept = stored.records.amounts.iter();
        Self {
            is_one_off,
            is_active: stored.item.active,
            is_named: !stored.records.names.is_empty(),
            planned,
            categories,
            links,
            said: said
                .map(|one| (one.answer.bill.on, one.answer.said))
                .collect(),
            kept: kept
                .map(|one| (one.bill.on, one.amount.minor_units))
                .collect(),
        }
    }

    /// The dates of its first bills.
    pub fn first_dates(&self) -> Vec<Date> {
        self.planned.keys().take(4).copied().collect()
    }

    /// Whether `payment` is linked to one of its bills, whose category is another.
    pub fn wants_otherwise(&self, payment: &Payment) -> bool {
        let mut bills = self.links.iter();
        bills.any(|(on, links)| {
            links.contains_key(&payment.id) && !self.is_of(*on, payment.category)
        })
    }

    /// Whether the bill of `on` is of this category, or was when it still had that day.
    fn is_of(&self, on: Date, category: CategoryId) -> bool {
        self.categories.get(&on.first_of_month()) == Some(&category)
    }

    fn bill(&self, on: Date) -> Bill {
        let kept = self.kept.get(&on);
        Bill {
            links: self.links.get(&on).cloned().unwrap_or_default(),
            said: self.said.get(&on).copied(),
            amount: kept.or_else(|| self.planned.get(&on)).copied(),
        }
    }

    /// Every day that has a bill or a row.
    fn days(&self) -> BTreeSet<Date> {
        let planned = self.planned.keys().chain(self.links.keys());
        let rows = self.said.keys().chain(self.kept.keys());
        planned.chain(rows).copied().collect()
    }

    fn of_month(&self, on: Date) -> Vec<Date> {
        let days = self.planned.keys().copied();
        days.filter(|day| self.is_one_off || day.first_of_month() == on.first_of_month())
            .collect()
    }

    /// Where the bill of `on` is in `after`: at the same place in its month, and the only one of a
    /// one-off wherever it is.
    fn went(&self, on: Date, after: &Self) -> Option<Date> {
        let at = self.of_month(on).iter().position(|day| *day == on)?;
        after.of_month(on).get(at).copied()
    }

    /// The bills of `after`, and what is left on days without one, as they were in this: each on the
    /// day it has now. What was wrong to do at all is the error.
    fn moved(&self, after: &Self) -> Result<BTreeMap<Date, Bill>, &'static str> {
        let mut moved = BTreeMap::new();
        let mut left = Vec::new();
        for on in self.days() {
            match self.went(on, after) {
                Some(to) => {
                    moved.insert(to, self.bill(on));
                }
                None => left.push(on),
            }
        }
        for on in left {
            let bill = self.bill(on);
            let has_somebodys = !bill.somebodys().is_empty();
            if has_somebodys && self.planned.contains_key(&on) {
                return Err("somebody's payment was left without its bill");
            }
            let Some(taker) = moved.get(&on) else {
                // Its day has no bill, or has one again.
                moved.insert(on, bill);
                continue;
            };
            if has_somebodys {
                return Err("somebody's payment went to another bill");
            }
            if bill.said.is_some() && bill.said != taker.said {
                return Err("an answer went to another bill");
            }
        }
        for on in after.planned.keys() {
            moved.entry(*on).or_default();
        }
        Ok(moved)
    }
}

/// Both items, and the payments so far.
pub(super) struct Household<'a> {
    pub before: &'a [Item; 2],
    pub after: &'a [Item; 2],
    pub payments: &'a [Payment],
}

impl Household<'_> {
    /// What `step` did wrong.
    pub fn wrong(&self, step: Step) -> Option<&'static str> {
        (0..2)
            .find_map(|at| self.item_wrong(at, step).err())
            .or_else(|| self.payments_wrong())
    }

    fn item_wrong(&self, at: usize, step: Step) -> Result<(), &'static str> {
        let (before, after) = (&self.before[at], &self.after[at]);
        if !matches!(step, Step::Changed) && before.planned != after.planned {
            return Err("the plan changed by itself");
        }
        let mut expected = before.moved(after)?;
        for (on, bill) in &mut expected {
            self.happens(at, *on, bill, step);
        }
        if after.days().iter().any(|on| !expected.contains_key(on)) {
            return Err("a day nobody spoke of has something");
        }
        for (on, was) in &expected {
            self.bill_wrong(at, *on, was)?;
        }
        Ok(())
    }

    /// Does to `bill`, that of `day`, what `step` says of it.
    fn happens(&self, item: usize, day: Date, bill: &mut Bill, step: Step) {
        match step {
            Step::Nothing | Step::Changed => {}
            Step::Linked {
                payment,
                at,
                on,
                amount_minor,
            } => {
                if (at, on) == (item, day) {
                    let link = (amount_minor, LinkBasis::Member);
                    bill.links.insert(payment, link);
                }
            }
            Step::Merged { gone, kept } => {
                if let Some(link) = bill.links.remove(&gone) {
                    bill.links.insert(kept, link);
                }
            }
            Step::Answered { at, on, said } => {
                if (at, on) == (item, day) {
                    bill.said = Some(said);
                }
            }
            Step::Settled { at, said } => {
                let is_settled = at == item && day.first_of_month() == date(2026, 11, 1);
                // These stand above settling, which never says them.
                let stands = matches!(bill.said, Some(BillSaid::StillOwed | BillSaid::PaidInFull));
                // Settled the same way already, or not settled, a month stays as it is.
                let now = self.after[item].said.get(&day).copied();
                if is_settled && !stands && now == said {
                    bill.said = said;
                }
            }
        }
    }

    /// What is wrong with the bill of `on`, which would be `was` if coffer did nothing by itself.
    fn bill_wrong(&self, at: usize, on: Date, was: &Bill) -> Result<(), &'static str> {
        let after = &self.after[at];
        let now = after.bill(on);
        if now.said != was.said {
            return Err("an answer was lost, or nobody gave it");
        }
        if now.somebodys() != was.somebodys() {
            return Err("somebody's payment left its bill, or nobody linked it");
        }
        let mut stays = was.clone();
        stays.links.retain(|payment, link| {
            now.links.contains_key(payment) || !self.may_go(at, on, *payment, *link)
        });
        if stays.is_closed() {
            if now.links != stays.links {
                return Err("a closed bill has other payments");
            }
            if !now.is_closed() {
                return Err("a closed bill opened");
            }
        }
        let planned = after.planned.get(&on);
        let is_of_plan = now.amount.as_ref() == planned;
        if now.amount != was.amount && (stays.is_paid() || !is_of_plan) {
            return Err("a paid bill shows another amount, or an open one that of another");
        }
        for (payment, link) in &now.links {
            if was.links.get(payment) != Some(link) && !self.may_come(at, on, *payment, *link) {
                return Err("a bill has a payment that isn't its own");
            }
        }
        Ok(())
    }

    fn payment(&self, id: TransactionId) -> Option<&Payment> {
        self.payments.iter().find(|one| one.id == id)
    }

    /// Whether something happened to this payment of the closed bill of `on` that has coffer take
    /// its link back.
    fn may_go(&self, at: usize, on: Date, id: TransactionId, link: (i64, LinkBasis)) -> bool {
        let (_, basis) = link;
        if is_somebodys(basis) {
            return false;
        }
        let after = &self.after[at];
        let is_gone = !after.planned.contains_key(&on);
        let pays_another = is_gone && self.bills_of(id) > 0;
        let is_elsewhere = self
            .payment(id)
            .is_some_and(|one| one.is_filed_elsewhere && !after.is_of(on, one.category));
        pays_another || (basis == LinkBasis::Exact && is_elsewhere)
    }

    /// Whether coffer may have linked this payment to the bill of `on` by itself.
    fn may_come(&self, at: usize, on: Date, id: TransactionId, link: (i64, LinkBasis)) -> bool {
        let (amount_minor, basis) = link;
        let after = &self.after[at];
        let Some(payment) = self.payment(id) else {
            return false;
        };
        after.planned.contains_key(&on)
            && amount_minor == payment.amount_minor
            && match basis {
                LinkBasis::Name => after.is_named,
                LinkBasis::Exact => {
                    let is_whole = after.bill(on).amount == Some(amount_minor);
                    is_whole && after.is_of(on, payment.category)
                }
                LinkBasis::Member | LinkBasis::Agent => false,
            }
    }

    /// How many links the payment has.
    fn bills_of(&self, id: TransactionId) -> usize {
        let links = self.after.iter().flat_map(|item| item.links.values());
        links.filter(|of_day| of_day.contains_key(&id)).count()
    }

    fn payments_wrong(&self) -> Option<&'static str> {
        let mut payments = self.payments.iter();
        let pays_two = payments.any(|one| self.bills_of(one.id) > 1);
        pays_two.then_some("a payment pays two bills")
    }
}
