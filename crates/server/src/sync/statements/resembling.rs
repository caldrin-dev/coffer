//! Which purchases already there a new line resembles, so that a person checks whether it is one
//! of them (the statement import design, §5). Pure.

use std::collections::HashMap;

use coffer_domain::ids::TransactionId;
use coffer_store::StatementPurchase;
use jiff::Span;
use jiff::civil::Date;

use crate::statement::{Line, Print};

/// How far apart the clearing dates of a line and its corrected version can be.
pub(super) const MOST_DAYS_APART: i32 = 4;

/// How many purchases one line is to be checked with. Thousands may look the same, and each pair
/// is audited under the write lock.
pub(super) const MOST_CHECKED: usize = 8;

/// `day`, `days` later.
pub(super) fn later(day: Date, days: i32) -> Date {
    day.saturating_add(Span::new().days(days))
}

/// The days on which a purchase may have cleared that a line of a file of `days` corrects.
pub(super) fn around(days: (Date, Date)) -> (Date, Date) {
    (
        later(days.0, -MOST_DAYS_APART),
        later(days.1, MOST_DAYS_APART),
    )
}

/// Two of the three that a line and a purchase agree on. The direction is in each.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Agreement {
    DayAndAmount(Date, i64),
    DayAndWording(Date, usize, bool),
    WordingAndAmount(usize, i64),
}

impl Agreement {
    /// Whether it is enough. `expected` says whether the purchase cleared on a day of the file:
    /// it had no reason to list one that didn't.
    pub(super) fn is_enough(self, expected: bool) -> bool {
        expected || matches!(self, Self::DayAndAmount(..))
    }
}

/// Texts by number, so that comparing thousands of them again and again costs little.
#[derive(Default)]
pub(super) struct Texts(HashMap<String, usize>);

impl Texts {
    pub(super) fn number(&mut self, text: &str) -> usize {
        let next = self.0.len();
        *self.0.entry(Print::normalized(text)).or_insert(next)
    }
}

pub(super) fn agreements(made_on: Date, wording: usize, amount_minor: i64) -> [Agreement; 3] {
    [
        Agreement::DayAndAmount(made_on, amount_minor),
        Agreement::DayAndWording(made_on, wording, amount_minor < 0),
        Agreement::WordingAndAmount(wording, amount_minor),
    ]
}

/// Where to look for what one that `cleared_on` that day and has the agreements `wanted`
/// resembles: each of these on each day near enough, the nearest first.
pub(super) fn nearest(
    cleared_on: Date,
    wanted: [Agreement; 3],
) -> impl Iterator<Item = (Agreement, Date)> {
    let days = (0..=MOST_DAYS_APART).flat_map(|days| [days, -days]);
    days.flat_map(move |days| wanted.map(|agreement| (agreement, later(cleared_on, days))))
}

/// Those of `purchases`, none of which the file lists, that each of the new `lines` resembles:
/// the nearest ones, and among many alike each line starts at another. `file` is the first and
/// last clearing date. The time is linear in both.
pub(super) fn resembling(
    lines: &[&Line],
    purchases: &[StatementPurchase],
    file: (Date, Date),
) -> Vec<Vec<TransactionId>> {
    let mut texts = Texts::default();
    let mut found_by: HashMap<(Agreement, Date), Vec<TransactionId>> = HashMap::new();
    for one in purchases {
        // Every statement record has the day it was made.
        let made_on = one.transacted_on.unwrap_or(one.posted_on);
        let wording = texts.number(one.description.as_str());
        let inside = (file.0..=file.1).contains(&one.posted_on);
        for agreement in agreements(made_on, wording, one.amount_minor) {
            if agreement.is_enough(inside) {
                let alike = found_by.entry((agreement, one.posted_on)).or_default();
                alike.push(one.transaction);
            }
        }
    }
    let mut turn = 0;
    let each = lines.iter().map(|line| {
        let wording = texts.number(&line.description);
        let wanted = agreements(line.made_on, wording, line.amount.minor_units);
        let mut found = Vec::new();
        for near in nearest(line.cleared_on, wanted) {
            let Some(alike) = found_by.get(&near) else {
                continue;
            };
            let in_turn = alike.iter().cycle().skip(turn % alike.len());
            for one in in_turn.take(alike.len().min(MOST_CHECKED)) {
                if !found.contains(one) {
                    found.push(*one);
                }
            }
        }
        found.truncate(MOST_CHECKED);
        turn += usize::from(!found.is_empty());
        found
    });
    each.collect()
}
