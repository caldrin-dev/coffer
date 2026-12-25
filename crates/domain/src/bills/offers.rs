//! The payments offered for every open bill, found by their amount and day instead of comparing each
//! bill with each payment. What makes a payment a bill's candidate is said in [`may_be`](super::may_be):
//! this only looks where those can be. The tests compare it with the plain way.
//!
//! Payments filed in one category share a [`Shelf`], and a split one is on the shelf of each of its
//! categories: however many ways purchases are split, a bill has two shelves to look at. Those that somebody or a name says something of for one
//! item, its own, are few: they are on shelves of the item too, to be taken off the count of the
//! others and judged by what is said of them.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use super::book::{Book, Standing};
use super::matching::judge;
use super::may_be::{Candidate, Candidates, MOST_CANDIDATES, NotLinked, may_be_its, why};
use super::shelf::{ANY, Counted, Shelf};
use super::types::{BillId, BillPayment, Weight};
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::Currency;

/// Where a part of a payment is filed, `None` being nowhere, and in which currency.
pub(super) type Filed = (Currency, Option<CategoryId>);

pub(super) fn filed_in(payment: &BillPayment) -> BTreeSet<Option<CategoryId>> {
    payment.parts.iter().map(|part| part.category).collect()
}

/// The shelves that have a payment partly filed in `category` or nowhere.
pub(super) fn partly_in(
    currency: Currency,
    category: Option<CategoryId>,
) -> impl Iterator<Item = Filed> {
    let own = category.map(|category| (currency, Some(category)));
    std::iter::once((currency, None)).chain(own)
}

/// Payments of which something is linked to nothing.
#[derive(Default)]
pub(super) struct Shelves {
    pub filed: BTreeMap<Filed, Shelf>,
    /// Those with a part filed nowhere, by their amounts too.
    nowhere: BTreeMap<Currency, Counted>,
    /// Those of them that also have a part in the category, and so are on two shelves.
    twice: BTreeMap<(Currency, CategoryId), Counted>,
}

impl Shelves {
    /// `places` are in order.
    fn new(book: &Book<'_>, places: impl IntoIterator<Item = usize>) -> Self {
        let mut filed: BTreeMap<Filed, Vec<(i64, usize)>> = BTreeMap::new();
        let mut twice: BTreeMap<_, Vec<(i64, usize)>> = BTreeMap::new();
        for at in places {
            let payment = book.payments[at].payment;
            let currency = payment.amount.currency;
            let categories = filed_in(payment);
            let is_partly_nowhere = categories.contains(&None);
            for category in categories {
                let entry = entry(book, at);
                filed.entry((currency, category)).or_default().push(entry);
                if let Some(category) = category.filter(|_| is_partly_nowhere) {
                    twice.entry((currency, category)).or_default().push(entry);
                }
            }
        }
        let nowhere = filed.iter().filter(|((_, category), _)| category.is_none());
        let nowhere = nowhere.map(|((currency, _), entries)| (*currency, Counted::new(entries)));
        let twice = twice.iter();
        Self {
            nowhere: nowhere.collect(),
            twice: twice
                .map(|(filed, entries)| (*filed, Counted::new(entries)))
                .collect(),
            filed: filed
                .into_iter()
                .map(|(filed, entries)| (filed, Shelf::new(entries)))
                .collect(),
        }
    }

    fn count(&self, area: &Area) -> usize {
        let nowhere = self.nowhere.get(&area.currency);
        let nowhere = nowhere.map_or(0, |of| area.count(of, 0));
        // Those of each category from the place on from which they count, whatever their amount,
        // with those of them that may be among the ones counted just now.
        let mut filed = Vec::new();
        for (&category, &since) in &area.filed_since {
            if let Some(shelf) = self.filed.get(&(area.currency, Some(category))) {
                let twice = self.twice.get(&(area.currency, category));
                filed.push((shelf.since(since), twice, since));
            }
        }
        if let [(places, twice, since)] = filed[..] {
            return nowhere + places.len() - twice.map_or(0, |of| area.count(of, since));
        }
        // The bills of one item are seldom in several categories. A payment may be in several of
        // them, so each is looked at.
        let last = filed.iter().filter_map(|(places, ..)| places.last()).max();
        let mut is_new = vec![true; last.map_or(0, |last| last + 1)];
        let mut count = nowhere;
        for &at in filed.iter().flat_map(|(places, ..)| *places) {
            count += usize::from(std::mem::take(&mut is_new[at]));
        }
        for (_, twice, since) in filed {
            for (amount, at) in twice.into_iter().flat_map(|of| of.since(since)) {
                if !is_new[at] && area.has(amount, at) {
                    is_new[at] = true;
                    count -= 1;
                }
            }
        }
        count
    }
}

pub(super) fn entry(book: &Book<'_>, at: usize) -> (i64, usize) {
    // It is above 0 and no more than the payment.
    let rest = i64::try_from(book.payments[at].rest());
    (rest.unwrap_or(i64::MAX), at)
}

/// Half to double `left`, which is above 0.
pub(super) fn about(left: i128) -> RangeInclusive<i64> {
    let whole = |amount: i128| i64::try_from(amount).unwrap_or(i64::MAX);
    whole((left + 1) / 2)..=whole(left * 2)
}

/// Where the payments are that count for some bills of one currency without a word said of them.
struct Area {
    currency: Currency,
    /// Those filed in a bill's category count at any amount from that place on.
    filed_since: BTreeMap<CategoryId, usize>,
    /// Those filed nowhere count at these amounts from that place on. No two overlap.
    steps: Vec<(RangeInclusive<i64>, usize)>,
}

impl Area {
    fn new(currency: Currency, bills: &[(&Standing<'_>, usize)]) -> Self {
        let mut filed_since = BTreeMap::new();
        let mut edges = Vec::new();
        for &(bill, since) in bills {
            if let Some(category) = bill.due.category {
                let known = filed_since.entry(category).or_insert(since);
                *known = since.min(*known);
            }
            let amounts = about(bill.left());
            edges.push((i128::from(*amounts.start()), true, since));
            edges.push((i128::from(*amounts.end()) + 1, false, since));
        }
        edges.sort_unstable();
        let mut steps = Vec::new();
        // How many bills count from each place at the amounts that the sweep is at.
        let mut open: BTreeMap<usize, usize> = BTreeMap::new();
        let mut from = 0;
        for (at, opens, since) in edges {
            if let Some((&first, _)) = open.first_key_value().filter(|_| at > from) {
                let whole = |amount: i128| i64::try_from(amount).unwrap_or(i64::MAX);
                steps.push((whole(from)..=whole(at - 1), first));
            }
            from = at;
            let known = open.entry(since).or_default();
            if opens {
                *known += 1;
            } else if *known > 1 {
                *known -= 1;
            } else {
                open.remove(&since);
            }
        }
        Self {
            currency,
            filed_since,
            steps,
        }
    }

    /// How many of `payments`, all partly filed nowhere, count from place `since` on.
    fn count(&self, payments: &Counted, since: usize) -> usize {
        let steps = self.steps.iter();
        steps
            .map(|(amounts, first)| payments.count(amounts, since.max(*first)))
            .sum()
    }

    /// Whether one that is partly filed nowhere counts.
    fn has(&self, amount: i64, at: usize) -> bool {
        let is_below = |(amounts, _): &(RangeInclusive<i64>, usize)| *amounts.end() < amount;
        let step = self.steps.get(self.steps.partition_point(is_below));
        step.is_some_and(|(amounts, since)| amounts.contains(&amount) && at >= *since)
    }
}

/// The payments of which a name or somebody says something for one item.
#[derive(Default)]
pub(super) struct Own {
    /// All of them, as they are among the household's.
    shelves: Shelves,
    /// Those that only a name says something of: they may be any of its bills'.
    pub named: BTreeMap<Currency, Shelf>,
    /// Those that a member linked to a date of the item: the rest may be another date's.
    pub linked: Vec<usize>,
    /// Those, and the ones that are none of its bills'.
    pub said: BTreeSet<usize>,
}

/// The nearest payments of one bill, by how far off they are and then their place.
#[derive(Default)]
struct Nearest(Vec<(i128, usize)>);

impl Nearest {
    /// Whether one farther off could still be among them.
    fn offer(&mut self, off: i128, at: usize, is_its: impl FnOnce() -> bool) -> bool {
        let one = (off, at);
        if self.0.len() == MOST_CANDIDATES && self.0.last() <= Some(&one) {
            return false;
        }
        if let Err(place) = self.0.binary_search(&one)
            && is_its()
        {
            self.0.insert(place, one);
            self.0.truncate(MOST_CANDIDATES);
        }
        true
    }
}

pub(super) struct Offers<'b, 'a> {
    pub book: &'b Book<'a>,
    pub shelves: Shelves,
    own: BTreeMap<PlannedItemId, Own>,
    nearest: BTreeMap<BillId, Vec<(i128, usize)>>,
    /// Why each payment shown so far is linked to nothing. `None` when it would be now.
    judged: BTreeMap<usize, Option<NotLinked>>,
}

impl<'b, 'a> Offers<'b, 'a> {
    pub fn new(book: &'b Book<'a>) -> Self {
        let mut offers = Self {
            book,
            shelves: Shelves::default(),
            own: BTreeMap::new(),
            nearest: BTreeMap::new(),
            judged: BTreeMap::new(),
        };
        let open = book.bills.values().filter(|bill| bill.takes_payments());
        let open: Vec<_> = open.collect();
        // None older is offered for any bill.
        let Some(first) = open.iter().map(|bill| book.first_since(bill)).min() else {
            return offers;
        };
        let has_rest = |at: &usize| book.payments[*at].rest() > 0;
        let places = || (first..book.payments.len()).filter(has_rest);
        offers.shelves = Shelves::new(book, places());
        let items: BTreeSet<_> = open.iter().map(|bill| bill.item.item).collect();
        offers.own = own(book, &items, places());
        offers
    }

    pub fn own(&self, item: PlannedItemId) -> Option<&Own> {
        self.own.get(&item)
    }

    /// The payments to show for `bills`, one bill or the open ones of an item.
    pub fn of(&mut self, bills: &[&Standing<'_>]) -> Candidates {
        let bills = bills.iter().filter(|bill| bill.takes_payments());
        let bills: Vec<_> = bills
            .map(|&bill| (bill, self.book.first_since(bill)))
            .collect();
        // For the place of each payment, the bill it is closest to. One that is among the closest
        // of all is among those of that bill.
        let mut closest: BTreeMap<usize, (i128, &Standing<'_>)> = BTreeMap::new();
        for &(bill, since) in &bills {
            for &(off, at) in self.nearest(bill, since) {
                let known = closest.entry(at).or_insert((off, bill));
                if off < known.0 {
                    *known = (off, bill);
                }
            }
        }
        let mut found: Vec<_> = closest.into_iter().collect();
        // Places follow the day and then the transaction.
        found.sort_by_key(|&(at, (off, _))| (off, at));
        found.truncate(MOST_CANDIDATES);
        let shown: Vec<_> = found
            .into_iter()
            .map(|(at, (_, bill))| self.candidate(at, bill))
            .collect();
        Candidates {
            others: self.count(&bills) - shown.len(),
            shown,
        }
    }

    fn candidate(&mut self, at: usize, bill: &Standing<'_>) -> Candidate {
        let paid = &self.book.payments[at];
        let judged = || {
            let judged = self.judged.entry(at);
            *judged.or_insert_with(|| judge(self.book, paid).err())
        };
        Candidate {
            transaction: paid.payment.transaction,
            left_minor: entry(self.book, at).0,
            why: why(paid, bill, judged),
        }
    }

    /// The closest in amount of those that may be this bill's.
    fn nearest(&mut self, bill: &Standing<'_>, since: usize) -> &[(i128, usize)] {
        let (book, shelves, own) = (self.book, &self.shelves, &self.own);
        self.nearest.entry(bill.id()).or_insert_with(|| {
            let mut nearest = Nearest::default();
            let left = bill.left();
            let near = i64::try_from(left).unwrap_or(i64::MAX);
            let mut offer = |amount: i64, at: usize| {
                let is_its = || may_be_its(book, &book.payments[at], bill);
                nearest.offer((i128::from(amount) - left).abs(), at, is_its)
            };
            let currency = bill.due.amount.currency;
            let amounts = about(left);
            for filed in partly_in(currency, bill.due.category) {
                if let Some(shelf) = shelves.filed.get(&filed) {
                    let by_amount = &shelf.by_amount;
                    by_amount.nearest(near, &amounts, since, &mut offer);
                }
            }
            if let Some(own) = own.get(&bill.item.item) {
                if let Some(named) = own.named.get(&currency) {
                    named.by_amount.nearest(near, &ANY, since, &mut offer);
                }
                for &at in &own.linked {
                    offer(entry(book, at).0, at);
                }
            }
            nearest.0
        })
    }

    /// How many payments may be one of `bills`, all of one item, or are filed in its category at
    /// another amount.
    fn count(&self, bills: &[(&Standing<'_>, usize)]) -> usize {
        let mut by_currency: BTreeMap<Currency, Vec<(&Standing<'_>, usize)>> = BTreeMap::new();
        for &(bill, since) in bills {
            let currency = bill.due.amount.currency;
            by_currency.entry(currency).or_default().push((bill, since));
        }
        let mut count = 0;
        for (currency, bills) in &by_currency {
            let area = Area::new(*currency, bills);
            count += self.shelves.count(&area);
            let Some(own) = self.own.get(&bills[0].0.item.item) else {
                continue;
            };
            count -= own.shelves.count(&area);
            let since = bills.iter().map(|(_, since)| *since).min();
            let named = own.named.get(currency).zip(since);
            count += named.map_or(0, |(named, since)| named.since(since).len());
            let counts = |at: &&usize| {
                let paid = &self.book.payments[**at];
                let mut bills = bills.iter();
                bills.any(|(bill, _)| paid.is_shown_or_counted(self.book, bill))
            };
            count += own.linked.iter().filter(counts).count();
        }
        count
    }
}

/// What is said for each of `items` of the payments at `places`.
fn own(
    book: &Book<'_>,
    items: &BTreeSet<PlannedItemId>,
    places: impl Iterator<Item = usize>,
) -> BTreeMap<PlannedItemId, Own> {
    /// What is said of a payment, the last holding over those before.
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Said {
        Named,
        Linked,
        NotIts,
    }
    let mut said: BTreeMap<PlannedItemId, BTreeMap<usize, Said>> = BTreeMap::new();
    for at in places {
        let paid = &book.payments[at];
        let named = paid.named.iter().map(|item| (item.item, Said::Named));
        let links = paid.links.iter().map(|(bill, by)| {
            let is_a_members = *by == Weight::Member;
            let said = if is_a_members {
                Said::Linked
            } else {
                Said::NotIts
            };
            (bill.item, said)
        });
        let refused = book.refused_for(paid.payment.transaction);
        let refused = refused.map(|item| (item, Said::NotIts));
        for (item, what) in named.chain(links).chain(refused) {
            if items.contains(&item) {
                let known = said.entry(item).or_default().entry(at);
                let known = known.or_insert(Said::Named);
                if what > *known {
                    *known = what;
                }
            }
        }
    }
    let own = |said: BTreeMap<usize, Said>| {
        let mut named: BTreeMap<Currency, Vec<(i64, usize)>> = BTreeMap::new();
        for (&at, _) in said.iter().filter(|(_, said)| **said == Said::Named) {
            let currency = book.payments[at].payment.amount.currency;
            named.entry(currency).or_default().push(entry(book, at));
        }
        let named = named.into_iter();
        let linked = said.iter().filter(|(_, said)| **said == Said::Linked);
        let more = said.iter().filter(|(_, said)| **said != Said::Named);
        Own {
            shelves: Shelves::new(book, said.keys().copied()),
            named: named.map(|(of, at)| (of, Shelf::new(at))).collect(),
            linked: linked.map(|(at, _)| *at).collect(),
            said: more.map(|(at, _)| *at).collect(),
        }
    };
    said.into_iter()
        .map(|(item, said)| (item, own(said)))
        .collect()
}
