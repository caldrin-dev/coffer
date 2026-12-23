//! Which payment paid which bill of a closed month (spec §8.9 R9c): of the occurrences a payment
//! fits, the nearest by date, the closest pairs first, so that one payment pays one bill and a
//! missed bill stays missed.
//!
//! Months are settled oldest first, each from the payments posted by the end of the month after
//! it, which is as late as one of its bills can be paid. What is posted later therefore changes
//! nothing in it, not even by taking a bill from a payment that then goes to it. Settling a month
//! says what paid its bills, and which of its own payments paid a bill of the next month early.
//! The other bills of the two months after compete for the payments meanwhile, and keep theirs
//! only when their own month is settled.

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

/// How many months' bills compete when one is settled, itself included: a payment from the last
/// week of the month after it may be for a bill of the month after that.
const MONTHS_COMPETING: usize = 3;

/// What is matched.
#[derive(Clone, Copy)]
pub(super) struct Candidates<'a> {
    pub(super) items: &'a [ItemInput],
    /// Those of [`bills_between`].
    pub(super) bills: &'a [Bill],
    /// By date.
    pub(super) rows: &'a [SpentTransaction],
    /// What refunds left of each of `rows`.
    pub(super) left: &'a [i128],
}

/// A payment that fits a bill, by their positions. In the order they are taken in: what might be a
/// budget's spending last, since it pays nothing.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Pair {
    unclear: bool,
    days_apart: i32,
    /// Posted before its bill. Half way between two bills, a payment is the older one's, paid late:
    /// were it the newer one's, that one's own late payment would be the next one's, and so on
    /// through every month with the same pattern, so that a month's answer would depend on where
    /// the reading starts.
    early: bool,
    bill_on: Date,
    amount_apart: i128,
    bill: usize,
    row: usize,
}

/// What each bill of the months settled was paid by, and the payments that paid one.
pub(super) struct Paired {
    /// One per bill.
    pub(super) seen: Vec<Seen>,
    pub(super) used: BTreeSet<usize>,
    /// The payments a bill of a settled month is unclear about: no later bill is about the same.
    pointed_at: BTreeSet<usize>,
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

/// Every payment that fits each bill, in the order they are taken in: the closest first, between
/// two as close a late one before an early one, and then the older bill's.
fn pairs(of: Candidates<'_>) -> Vec<Pair> {
    let Candidates {
        items,
        bills,
        rows,
        left,
    } = of;
    let mut plans = BudgetPlans::new(items);
    let mut by_key: BTreeMap<PoolKey, Vec<usize>> = BTreeMap::new();
    for (at, row) in rows.iter().enumerate() {
        if !row.possible_duplicate && left.get(at).is_some_and(|&one| one > 0) {
            by_key
                .entry((row.category, row.currency))
                .or_default()
                .push(at);
        }
    }
    let mut pairs = Vec::new();
    for (position, bill) in bills.iter().enumerate() {
        let days = window(rows, bill.on);
        let of_key = by_key.get(&bill.key).map_or(&[][..], Vec::as_slice);
        let from = of_key.partition_point(|at| *at < days.start);
        for &at in of_key.iter().skip(from).take_while(|at| **at < days.end) {
            let (Some(row), Some(&amount)) = (rows.get(at), left.get(at)) else {
                continue;
            };
            if fits(amount, bill, items) {
                pairs.push(Pair {
                    unclear: bill.settled.is_none()
                        && !plans.tells_apart(amount, row.posted_on, bill),
                    days_apart: bill
                        .on
                        .until(row.posted_on)
                        .map_or(i32::MAX, |span| span.get_days().abs()),
                    early: row.posted_on < bill.on,
                    bill_on: bill.on,
                    amount_apart: (amount - bill.amount).abs(),
                    bill: position,
                    row: at,
                });
            }
        }
    }
    pairs.sort_unstable();
    pairs
}

/// Whether the forecast's reading of today's month lets `row` pay `bill` when the month before it
/// is settled. What the forecast paid is out of this. A payment posted in today's month pays an
/// earlier month's bill only when the forecast takes that payment for one too, or it would stay on
/// this month's budgets as well. And a bill of this month that the forecast found paid by an
/// earlier month's payment takes no second one, or both would come off that month's budgets. Any
/// other bill of this month competes as it will once this month is over, whatever the forecast says
/// of it, so that an earlier month reads the same on both days.
fn allowed(
    this_month: &ThisMonth,
    items: &[ItemInput],
    bill: &Bill,
    row: &SpentTransaction,
) -> bool {
    match (this_month.holds(bill.on), this_month.holds(row.posted_on)) {
        (true, true) => true,
        _ if this_month.paid_with(row) => false,
        (true, false) => !this_month.paid_early(items, bill),
        (false, true) => this_month.took(row),
        (false, false) => true,
    }
}

/// Settles each of `months`, oldest first and one after another, which `of` covers.
pub(super) fn pair(
    of: Candidates<'_>,
    months: &[CalendarMonth],
    this_month: Option<&ThisMonth>,
) -> Paired {
    // Each pair, sorted once, is looked at in its bill's month and the two before, at most.
    let mut rounds: Vec<Vec<Pair>> = vec![Vec::new(); months.len()];
    let round_of: BTreeMap<CalendarMonth, usize> = months.iter().copied().zip(0..).collect();
    let after_last = months.last().map(|month| month.next());
    for one in pairs(of) {
        let (Ok(month), Some(row)) = (CalendarMonth::of(one.bill_on), of.rows.get(one.row)) else {
            continue;
        };
        let own = round_of.get(&month).copied().unwrap_or_else(|| {
            months.len() + usize::from(after_last.is_some_and(|after| month > after))
        });
        for at in (own + 1).saturating_sub(MONTHS_COMPETING)..=own {
            if let (Some(settling), Some(round)) = (months.get(at), rounds.get_mut(at))
                && row.posted_on <= settling.next().first_day().last_of_month()
            {
                round.push(one);
            }
        }
    }

    let mut paired = Paired {
        seen: vec![Seen::Nothing; of.bills.len()],
        used: BTreeSet::new(),
        pointed_at: BTreeSet::new(),
    };
    for (&month, round) in months.iter().zip(&rounds) {
        // Only the month before today's can hold bills that today's payments paid.
        let forecast = this_month.filter(|this_month| this_month.holds(month.next().first_day()));
        settle(month, round, of, forecast, &mut paired);
    }
    paired
}

/// Settles `month` from the pairs that compete in it, in the order they are taken in.
fn settle(
    month: CalendarMonth,
    round: &[Pair],
    of: Candidates<'_>,
    this_month: Option<&ThisMonth>,
    paired: &mut Paired,
) {
    let next = month.next();
    let is_in = |month: CalendarMonth, day: Date| CalendarMonth::of(day) == Ok(month);
    // A payment that may be early for a bill two months after isn't this month's: when that month
    // comes, the forecast may give it to that bill.
    let early: BTreeSet<usize> = round
        .iter()
        .filter(|one| !one.unclear && one.bill_on >= next.next().first_day())
        .map(|one| one.row)
        .collect();
    let mut taken = BTreeSet::new();
    let mut had = BTreeSet::new();
    for one in round {
        let (Some(bill), Some(row), Some(&amount)) = (
            of.bills.get(one.bill),
            of.rows.get(one.row),
            of.left.get(one.row),
        ) else {
            continue;
        };
        let its_own = is_in(month, one.bill_on);
        let out = paired.used.contains(&one.row)
            || matches!(paired.seen.get(one.bill), Some(Seen::Paid(..)))
            || taken.contains(&one.row)
            || had.contains(&one.bill)
            || (one.unclear && paired.pointed_at.contains(&one.row))
            || (its_own && early.contains(&one.row))
            || this_month.is_some_and(|this_month| !allowed(this_month, of.items, bill, row));
        if out {
            continue;
        }
        taken.insert(one.row);
        had.insert(one.bill);
        let paid_early = is_in(next, one.bill_on) && is_in(month, row.posted_on);
        let Some(seen) = paired.seen.get_mut(one.bill) else {
            continue;
        };
        if one.unclear {
            if its_own {
                *seen = Seen::Unclear(one.row, amount);
                paired.pointed_at.insert(one.row);
            }
        } else if its_own || paid_early {
            *seen = Seen::Paid(one.row, amount);
            paired.used.insert(one.row);
        }
    }
}
