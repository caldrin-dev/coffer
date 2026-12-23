//! Which payment paid which bill of a closed month (spec §8.9 R9c): of the occurrences a payment
//! fits, the nearest by date, the closest pairs first, so that one payment pays one bill and a
//! missed bill stays missed.
//!
//! Months are settled oldest first, each from the payments posted by the end of the month after
//! it, which is as late as one of its bills can be paid. What is posted later therefore changes
//! nothing in it, not even by taking a bill from a payment that then goes to it. The bills of the
//! months after compete for the payments meanwhile, and keep theirs only when their own month is
//! settled.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use jiff::Span;
use jiff::civil::Date;

use super::this_month::ThisMonth;
use crate::forecast::ItemInput;
use crate::forecast::SpentTransaction;
use crate::forecast::bill_matching::{BILL_EARLY_PAYMENT_DAYS, Bill, BudgetPlans, Seen, fits};
use crate::forecast::reduction::{PoolKey, is_stored_budget, pool_key};
use crate::forecast::settled::settlement_of;
use crate::plan::{CalendarMonth, SettlementKind};

/// How many months after a bill's own a payment that may be its can be posted in, itself included:
/// one from the last week of a month may be for a bill two months after the month being settled.
const MONTHS_COMPETING: usize = 3;

/// A payment that fits a bill, by their positions. In the order they are taken in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Pair {
    days_apart: i32,
    bill_on: Date,
    amount_apart: i128,
    bill: usize,
    row: usize,
    /// It might be a budget's spending, so it pays nothing.
    unclear: bool,
}

/// What each bill of the months settled was paid by, and the payments that paid one.
pub(super) struct Paired {
    /// One per bill.
    pub(super) seen: Vec<Seen>,
    pub(super) used: BTreeSet<usize>,
}

/// The bills dated from `first` to the last week a payment of `last` may be for, by date and then
/// input order. One settled as skipped takes no part.
pub(super) fn bills_between(items: &[ItemInput], first: Date, last: Date) -> Vec<Bill> {
    let until_exclusive = last
        .checked_add(Span::new().days(BILL_EARLY_PAYMENT_DAYS + 1))
        .unwrap_or(Date::MAX);
    let mut bills: Vec<Bill> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| !is_stored_budget(item))
        .filter_map(|(index, item)| Some((index, item, pool_key(item)?)))
        .flat_map(|(index, item, key)| {
            item.occurrences(first, until_exclusive)
                .into_iter()
                .map(move |on| Bill {
                    on,
                    index,
                    key,
                    amount: i128::from(item.amount.minor_units),
                    settled: settlement_of(item, on),
                    before_history: false,
                })
        })
        .filter(|bill| bill.settled != Some(SettlementKind::Skipped))
        .collect();
    bills.sort_by_key(|bill| (bill.on, bill.index));
    bills
}

/// The positions in `rows`, which are by date, of those posted from a week before `on` to the end
/// of the month after it.
fn window(rows: &[SpentTransaction], on: Date) -> Range<usize> {
    let from = on
        .checked_sub(Span::new().days(BILL_EARLY_PAYMENT_DAYS))
        .unwrap_or(Date::MIN);
    let through =
        CalendarMonth::of(on).map_or(on, |month| month.next().first_day().last_of_month());
    rows.partition_point(|row| row.posted_on < from)
        ..rows.partition_point(|row| row.posted_on <= through)
}

/// Every payment that fits each bill, the closest first; between two as close, the older bill's.
/// `left` is what refunds left of each of `rows`, which are by date.
///
/// `this_month` is the forecast's to say: what it paid is out of this. A payment posted in it pays
/// an earlier month's bill only when the forecast takes that payment for one too, or it would stay
/// on this month's budgets as well. And one of its bills takes no payment from an earlier month
/// that the forecast didn't give it, or it would be on neither.
fn pairs(
    items: &[ItemInput],
    bills: &[Bill],
    rows: &[SpentTransaction],
    left: &[i128],
    this_month: Option<&ThisMonth>,
) -> Vec<Pair> {
    let mut plans = BudgetPlans::new(items);
    let mut by_key: BTreeMap<PoolKey, Vec<usize>> = BTreeMap::new();
    for (at, row) in rows.iter().enumerate() {
        let paid_this_months = this_month.is_some_and(|month| month.paid_with(row));
        if !row.possible_duplicate && !paid_this_months && left.get(at).is_some_and(|&one| one > 0)
        {
            by_key
                .entry((row.category, row.currency))
                .or_default()
                .push(at);
        }
    }
    let mut pairs = Vec::new();
    for (position, bill) in bills.iter().enumerate() {
        let bill_is_this_months = this_month.is_some_and(|month| month.holds(bill.on));
        if bill_is_this_months && this_month.is_some_and(|month| month.paid(items, bill)) {
            continue;
        }
        let days = window(rows, bill.on);
        let of_key = by_key.get(&bill.key).map_or(&[][..], Vec::as_slice);
        let from = of_key.partition_point(|at| *at < days.start);
        for &at in of_key.iter().skip(from).take_while(|at| **at < days.end) {
            let (Some(row), Some(&amount)) = (rows.get(at), left.get(at)) else {
                continue;
            };
            let row_is_this_months = this_month.is_some_and(|month| month.holds(row.posted_on));
            let allowed = match (bill_is_this_months, row_is_this_months) {
                (true, false) => false,
                (false, true) => this_month.is_some_and(|month| month.took(row)),
                _ => true,
            };
            if allowed && fits(amount, bill, items) {
                pairs.push(Pair {
                    days_apart: bill
                        .on
                        .until(row.posted_on)
                        .map_or(i32::MAX, |span| span.get_days().abs()),
                    bill_on: bill.on,
                    amount_apart: (amount - bill.amount).abs(),
                    bill: position,
                    row: at,
                    unclear: bill.settled.is_none()
                        && !plans.tells_apart(amount, row.posted_on, bill),
                });
            }
        }
    }
    pairs.sort_unstable();
    pairs
}

/// Settles each of `months`, oldest first and one after another, which `bills` and `rows` cover.
pub(super) fn pair(
    items: &[ItemInput],
    bills: &[Bill],
    rows: &[SpentTransaction],
    left: &[i128],
    months: &[CalendarMonth],
    this_month: Option<&ThisMonth>,
) -> Paired {
    // Each pair, sorted once, is looked at in its bill's month and the two before, at most.
    let mut rounds: Vec<Vec<Pair>> = vec![Vec::new(); months.len()];
    let round_of: BTreeMap<CalendarMonth, usize> = months.iter().copied().zip(0..).collect();
    let ends: Vec<Date> = months
        .iter()
        .map(|month| month.next().first_day().last_of_month())
        .collect();
    let after_last = months.last().map(|month| month.next());
    for one in pairs(items, bills, rows, left, this_month) {
        let Ok(month) = CalendarMonth::of(one.bill_on) else {
            continue;
        };
        let own = round_of.get(&month).copied().unwrap_or_else(|| {
            months.len() + usize::from(after_last.is_some_and(|after| month > after))
        });
        let posted = rows.get(one.row).map_or(Date::MAX, |row| row.posted_on);
        for at in (own + 1).saturating_sub(MONTHS_COMPETING)..=own {
            if ends.get(at).is_some_and(|&end| posted <= end)
                && let Some(round) = rounds.get_mut(at)
            {
                round.push(one);
            }
        }
    }

    let mut paired = Paired {
        seen: vec![Seen::Nothing; bills.len()],
        used: BTreeSet::new(),
    };
    let mut pointed_at = BTreeSet::new();
    for (&month, round) in months.iter().zip(&rounds) {
        let mut paid = BTreeSet::new();
        let mut taken = BTreeSet::new();
        let mut settled_now = Vec::new();
        for one in round.iter().filter(|one| !one.unclear) {
            if paired.used.contains(&one.row)
                || taken.contains(&one.row)
                || paid.contains(&one.bill)
            {
                continue;
            }
            paid.insert(one.bill);
            taken.insert(one.row);
            if CalendarMonth::of(one.bill_on) == Ok(month) {
                settled_now.push(*one);
            }
        }
        for one in round.iter().filter(|one| one.unclear) {
            if CalendarMonth::of(one.bill_on) == Ok(month)
                && !paid.contains(&one.bill)
                && !taken.contains(&one.row)
                && !paired.used.contains(&one.row)
                && pointed_at.insert(one.row)
            {
                paid.insert(one.bill);
                if let (Some(seen), Some(&amount)) =
                    (paired.seen.get_mut(one.bill), left.get(one.row))
                {
                    *seen = Seen::Unclear(one.row, amount);
                }
            }
        }
        for one in settled_now {
            paired.used.insert(one.row);
            if let (Some(seen), Some(&amount)) = (paired.seen.get_mut(one.bill), left.get(one.row))
            {
                *seen = Seen::Paid(one.row, amount);
            }
        }
    }
    paired
}
