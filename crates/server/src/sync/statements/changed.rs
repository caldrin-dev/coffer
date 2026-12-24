//! Which new lines may be changed versions of purchases already there (the statement import
//! design, §5). Pure.

use std::collections::{HashMap, HashSet};

use coffer_domain::transactions::Buyer;
use coffer_store::StatementPurchase;
use jiff::Span;
use jiff::civil::Date;

use crate::statement::{Line, Print};

/// How far apart the clearing dates of a line and its changed version can be.
pub(super) const MOST_DAYS_APART: i32 = 4;

/// How many purchases one line is to be checked with. Thousands may look the same, and each pair
/// is audited under the write lock.
const MOST_CHECKED: usize = 8;

/// `day`, `days` later.
pub(super) fn later(day: Date, days: i32) -> Date {
    day.saturating_add(Span::new().days(days))
}

/// What a new line may be.
pub(super) enum Resembles {
    Nothing,
    /// A changed version of the purchase at this position and of no other, and no other line is.
    Only(usize),
    /// One of these, or none: only a person can say.
    AnyOf(Vec<usize>),
}

/// What two entries agree on. The direction is in each.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Agreement {
    All(Date, usize, i64),
    DayAndAmount(Date, i64),
    DayAndWording(Date, usize, bool),
    WordingAndAmount(usize, i64),
}

/// Whose purchase it has to be.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Whose {
    /// Of the buyer with this name, or of nobody named.
    Named(Option<usize>),
    Anyones,
}

/// A line or a purchase, as far as they are compared.
pub(super) struct Entry {
    made_on: Date,
    cleared_on: Date,
    amount_minor: i64,
    wording: usize,
    buyer: Option<usize>,
    /// The file had no reason to list it, so the day it was made and the amount must agree.
    outside: bool,
    /// No other entry has its print.
    alone: bool,
}

/// Texts by number, so that comparing thousands of them again and again costs little.
#[derive(Default)]
pub(super) struct Texts(HashMap<String, usize>);

impl Texts {
    fn number(&mut self, text: String) -> usize {
        let next = self.0.len();
        *self.0.entry(text).or_insert(next)
    }

    /// `alone` says whether the file has its print once.
    pub(super) fn line(&mut self, line: &Line, alone: bool) -> Entry {
        let buyer = line.buyer.as_deref().and_then(Buyer::from_provider);
        Entry {
            made_on: line.made_on,
            cleared_on: line.cleared_on,
            amount_minor: line.amount.minor_units,
            wording: self.number(Print::normalized(&line.description)),
            buyer: buyer.map(|buyer| self.number(buyer.key())),
            outside: false,
            alone,
        }
    }

    /// `file` is its first and last clearing date, and `alone` says whether the account holds one
    /// record of the print that `purchase` shows.
    pub(super) fn purchase(
        &mut self,
        purchase: &StatementPurchase,
        file: (Date, Date),
        alone: bool,
    ) -> Entry {
        let buyer = purchase.buyer.as_ref();
        Entry {
            // Every statement record has the day it was made.
            made_on: purchase.transacted_on.unwrap_or(purchase.posted_on),
            cleared_on: purchase.posted_on,
            amount_minor: purchase.amount_minor,
            wording: self.number(Print::normalized(purchase.description.as_str())),
            buyer: buyer.map(|buyer| self.number(buyer.key())),
            outside: purchase.posted_on < file.0 || purchase.posted_on > file.1,
            alone,
        }
    }
}

impl Entry {
    fn all(&self) -> Agreement {
        Agreement::All(self.made_on, self.wording, self.amount_minor)
    }

    /// The pairs of which one has to agree.
    fn pairs(&self) -> Vec<Agreement> {
        let mut pairs = vec![Agreement::DayAndAmount(self.made_on, self.amount_minor)];
        if !self.outside {
            let out = self.amount_minor < 0;
            pairs.push(Agreement::DayAndWording(self.made_on, self.wording, out));
            pairs.push(Agreement::WordingAndAmount(self.wording, self.amount_minor));
        }
        pairs
    }

    /// What finds those it resembles, whoever bought them.
    fn resembling(&self) -> Vec<(Agreement, Whose)> {
        let pairs = self.pairs().into_iter();
        pairs.map(|pair| (pair, Whose::Anyones)).collect()
    }

    /// What finds those it fits: of the same buyer or with one of the two unnamed, or else equal
    /// in all but the buyer.
    fn fitting(&self) -> Vec<(Agreement, Whose)> {
        let whose = match self.buyer {
            Some(_) => vec![Whose::Named(self.buyer), Whose::Named(None)],
            None => vec![Whose::Anyones],
        };
        let mut fitting = vec![(self.all(), Whose::Anyones)];
        for pair in self.pairs() {
            fitting.extend(whose.iter().map(|whose| (pair, *whose)));
        }
        fitting
    }
}

/// Entries, by their positions, under all that finds them.
struct Index(HashMap<(Agreement, Whose, Date), Vec<usize>>);

impl Index {
    fn of<'e>(entries: impl Iterator<Item = (usize, &'e Entry)>) -> Self {
        let mut index: HashMap<_, Vec<usize>> = HashMap::new();
        for (at, entry) in entries {
            for agreement in entry.pairs().into_iter().chain([entry.all()]) {
                for whose in [Whose::Named(entry.buyer), Whose::Anyones] {
                    let key = (agreement, whose, entry.cleared_on);
                    index.entry(key).or_default().push(at);
                }
            }
        }
        Self(index)
    }

    /// Up to `most` of those that one of `wanted` finds near `day`, the nearest first. Among many
    /// alike it starts at the one whose `turn` it is, and looks at no more than it needs.
    fn find(
        &self,
        day: Date,
        wanted: &[(Agreement, Whose)],
        turn: usize,
        most: usize,
    ) -> Vec<usize> {
        let mut found = Vec::new();
        for day in (0..=MOST_DAYS_APART).flat_map(|days| [later(day, days), later(day, -days)]) {
            for (agreement, whose) in wanted {
                let Some(alike) = self.0.get(&(*agreement, *whose, day)) else {
                    continue;
                };
                let in_turn = alike.iter().cycle().skip(turn % alike.len());
                for one in in_turn.take(alike.len().min(most)) {
                    if !found.contains(one) {
                        found.push(*one);
                    }
                }
            }
        }
        found.truncate(most);
        found
    }

    /// The one that `entry` fits, if there is one and no more.
    fn only(&self, entry: &Entry) -> Option<usize> {
        match self.find(entry.cleared_on, &entry.fitting(), 0, 2)[..] {
            [one] => Some(one),
            _ => None,
        }
    }
}

/// What each of the new `lines` may be, among the `purchases` that the file doesn't list. The
/// time is linear in both.
pub(super) fn compare(lines: &[Entry], purchases: &[Entry]) -> Vec<Resembles> {
    let new = Index::of(lines.iter().enumerate());
    let old = Index::of(purchases.iter().enumerate());
    let only = |at: usize, line: &Entry| {
        let its = old.only(line)?;
        let purchase = purchases.get(its)?;
        let one_to_one = line.alone && purchase.alone && new.only(purchase) == Some(at);
        one_to_one.then_some(its)
    };
    let each = lines.iter().enumerate();
    let only: Vec<Option<usize>> = each.map(|(at, line)| only(at, line)).collect();
    let taken: HashSet<usize> = only.iter().flatten().copied().collect();
    let left = purchases.iter().enumerate();
    let left = Index::of(left.filter(|(at, _)| !taken.contains(at)));
    let mut turn = 0;
    let resembles = lines.iter().zip(only).map(|(line, only)| {
        if let Some(its) = only {
            return Resembles::Only(its);
        }
        let any = left.find(line.cleared_on, &line.resembling(), turn, MOST_CHECKED);
        if any.is_empty() {
            return Resembles::Nothing;
        }
        turn += 1;
        Resembles::AnyOf(any)
    });
    resembles.collect()
}
