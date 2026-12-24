//! Which new lines look like changed versions of purchases already there (the statement import
//! design, §5). Pure.

use std::collections::{HashMap, VecDeque};

use coffer_store::StatementPurchase;
use jiff::Span;
use jiff::civil::Date;

use crate::statement::{Line, Print};

/// How far apart the clearing dates of a line and its changed version can be.
pub(super) const MOST_DAYS_APART: i32 = 4;

/// `day`, `days` later.
pub(super) fn later(day: Date, days: i32) -> Date {
    day.saturating_add(Span::new().days(days))
}

/// What a line and a purchase agree on: two of the day it was made, the wording and the amount,
/// or all three. The direction is in each.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Agreement<'a> {
    All(Date, &'a str, i64),
    DayAndAmount(Date, i64),
    DayAndWording(Date, &'a str, bool),
    WordingAndAmount(&'a str, i64),
}

fn agreements(made_on: Date, wording: &str, amount_minor: i64) -> [Agreement<'_>; 4] {
    [
        Agreement::All(made_on, wording, amount_minor),
        Agreement::DayAndAmount(made_on, amount_minor),
        Agreement::DayAndWording(made_on, wording, amount_minor < 0),
        Agreement::WordingAndAmount(wording, amount_minor),
    ]
}

/// The purchases of each agreement and clearing date, in their own order.
type Waiting<'a> = HashMap<(Agreement<'a>, Date), VecDeque<usize>>;

/// The first purchase not `taken` that waits under one of `keys`.
fn first_free<'a>(
    waiting: &mut Waiting<'a>,
    taken: &[bool],
    keys: &[(Agreement<'a>, Date)],
) -> Option<usize> {
    let mut first: Option<usize> = None;
    for key in keys {
        let Some(queue) = waiting.get_mut(key) else {
            continue;
        };
        while queue
            .front()
            .is_some_and(|&one| taken.get(one).copied().unwrap_or(true))
        {
            queue.pop_front();
        }
        if let Some(&one) = queue.front() {
            first = Some(first.map_or(one, |known| known.min(one)));
        }
    }
    first
}

/// For each of `new`, the position in `purchases` of the one it looks like a changed version of.
/// They are paired one for one: those agreeing on all three first, then the fewest days apart,
/// then in the order of the file. `file` is its first and last clearing date: a purchase outside
/// it, which the file had no reason to list, must agree on the day it was made and the amount.
/// The time is linear in both, since thousands of lines may look the same.
pub(super) fn pair(
    new: &[&Line],
    purchases: &[StatementPurchase],
    file: (Date, Date),
) -> Vec<Option<usize>> {
    let worded: Vec<String> = purchases
        .iter()
        .map(|one| Print::normalized(one.description.as_str()))
        .collect();
    let mut waiting: Waiting<'_> = HashMap::new();
    for (position, (purchase, wording)) in purchases.iter().zip(&worded).enumerate() {
        // Every statement record has the day it was made.
        let Some(made_on) = purchase.transacted_on else {
            continue;
        };
        let outside = purchase.posted_on < file.0 || purchase.posted_on > file.1;
        for agreement in agreements(made_on, wording, purchase.amount_minor) {
            if outside && !matches!(agreement, Agreement::All(..) | Agreement::DayAndAmount(..)) {
                continue;
            }
            let key = (agreement, purchase.posted_on);
            waiting.entry(key).or_default().push_back(position);
        }
    }

    let wordings: Vec<String> = new
        .iter()
        .map(|line| Print::normalized(&line.description))
        .collect();
    let mut taken = vec![false; purchases.len()];
    let mut pairs = vec![None; new.len()];
    for on_all_three in [true, false] {
        for apart in 0..=MOST_DAYS_APART {
            for ((line, wording), pair) in new.iter().zip(&wordings).zip(&mut pairs) {
                if pair.is_some() {
                    continue;
                }
                let [all, two @ ..] = agreements(line.made_on, wording, line.amount.minor_units);
                let days = [
                    later(line.cleared_on, -apart),
                    later(line.cleared_on, apart),
                ];
                let agreed: &[Agreement<'_>] = if on_all_three { &[all] } else { &two };
                let keys = days
                    .iter()
                    .flat_map(|day| agreed.iter().map(|one| (*one, *day)));
                let found = first_free(&mut waiting, &taken, &keys.collect::<Vec<_>>());
                if let Some(slot) = found.and_then(|one| taken.get_mut(one)) {
                    *slot = true;
                    *pair = found;
                }
            }
        }
    }
    pairs
}
