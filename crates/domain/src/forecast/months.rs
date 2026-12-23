//! What each month's bills took of what it spent, and left to its budgets (spec §8.9 R9c).
//!
//! One record covers a range of months, and everything that reads a closed month reads it: a past
//! month's buckets, the earlier months of a budget that repeats less often than monthly, and plan
//! versus actual's rollovers. The payments are matched to the bills once for the whole range, by
//! [`pairing`]. A payment comes off the budgets of the month it was posted in, whichever month's
//! bill it paid. A bill settled as paid that no payment fits claims its amount from what its own
//! month spent, and from no other.
//!
//! What a month spent is added up from the same transactions the payments are among, so a bill
//! can't take what the month never counted.
//!
//! Today's month isn't closed: it stays what the forecast says ([`this_month`]), which may give
//! one of its payments to last month's missed bill where the record calls that bill missed.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Span;
use jiff::civil::Date;

use super::bill_matching::{
    BILL_EARLY_PAYMENT_DAYS, Bill, Matching, Seen, after_refunds, payments_read_from,
};
use super::reduction::PoolKey;
use super::{ForecastError, ForecastInput, ItemInput, LineSource, SpentTransaction, money};
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::Money;
use crate::plan::{CalendarMonth, SettlementKind};
use this_month::ThisMonth;

mod pairing;
mod this_month;

/// How many months before the first one asked for are matched too. A payment of that month may have
/// paid a bill of the month before, which depends on what paid the bills of the one before that,
/// and so on: each step back needs another bill of a like amount that a payment was between, so
/// this many are enough for a month to read the same whichever months are read with it.
const MONTHS_BEFORE: i8 = 4;

/// Which charges a refund can undo, so that they pay no bill. Any other refund only lowers what
/// the month it was posted in spent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefundsUndo {
    /// One of the refund's own month, so that nothing refunded later changes a closed month.
    ItsMonth,
    /// For a refund posted by this day, one of any month read: the months are reported as one.
    AnyMonthThrough(Date),
}

/// What a record of months is worked out from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthsInput {
    pub today: Date,
    /// The first month asked for.
    pub from: CalendarMonth,
    /// The last one: today's at most.
    pub through: CalendarMonth,
    /// The plan of every month [`months_read`] covers: one input per span of months an item's
    /// values are in force for.
    pub items: Vec<ItemInput>,
    /// Every transaction of the days [`months_read`] says, by one rule of what counts. What each
    /// month spent is their sum.
    pub spent_transactions: Vec<SpentTransaction>,
    pub refunds: RefundsUndo,
    /// Today's month as the forecast matches it, at `today`. Needed when it is asked for, or
    /// follows the last month asked for, whose bills it may hold payments for.
    pub this_month: Option<ForecastInput>,
}

/// The first and last day whose transactions a record of the months `from` to `through` reads.
#[must_use]
pub fn months_read(from: CalendarMonth, through: CalendarMonth, today: Date) -> (Date, Date) {
    let last = through.next().first_day().last_of_month().min(today);
    let first = first_matched(from)
        .checked_sub(Span::new().days(BILL_EARLY_PAYMENT_DAYS))
        .unwrap_or(Date::MIN);
    (first, last)
}

/// The first day of the first month matched for `from`.
fn first_matched(from: CalendarMonth) -> Date {
    from.first_day()
        .checked_sub(Span::new().months(MONTHS_BEFORE))
        .unwrap_or(from.first_day())
}

/// One dated occurrence of a stored item.
type OccurrenceId = (PlannedItemId, Date);

fn occurrence_of(items: &[ItemInput], bill: &Bill) -> Option<OccurrenceId> {
    match items.get(bill.index)?.source {
        LineSource::PlannedItem { id } => Some((id, bill.on)),
        LineSource::Hypothetical { .. } => None,
    }
}

/// What one month did with one category's money in one currency.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Pool {
    /// Net of refunds.
    spent: i128,
    /// What its bills leave of it. Below 0 only when refunds exceed what was spent.
    on_budgets: i128,
    /// What bills settled as paid, that no payment fits, took of it.
    claimed: i128,
}

/// What bills and one-offs take from a month's spending in one category, which is then no
/// budget's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakenByBills {
    pub month: CalendarMonth,
    pub category: CategoryId,
    pub amount: Money,
}

/// The months `from` to `through`: what paid each bill, and what bills left to the budgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthsRecord {
    from: CalendarMonth,
    through: CalendarMonth,
    pub(super) items: Vec<ItemInput>,
    /// By date. [`Seen`] and `refunds_alone` hold positions in it.
    pub(super) rows: Vec<SpentTransaction>,
    /// What paid each occurrence.
    pub(super) seen: BTreeMap<OccurrenceId, Seen>,
    pools: BTreeMap<(CalendarMonth, PoolKey), Pool>,
    /// The refunds that undid no charge.
    refunds_alone: Vec<usize>,
}

/// Matches the payments of `input`'s months to their bills, once, and says what each month's bills
/// leave to its budgets.
///
/// # Errors
/// [`ForecastError::IncompleteInput`] when the months are out of order or after today's, or
/// `this_month` is needed and isn't at `today`; [`ForecastError::OutOfRange`] when a day is past
/// the calendar's.
pub fn record_months(input: MonthsInput) -> Result<MonthsRecord, ForecastError> {
    let MonthsInput {
        today,
        from,
        through,
        items,
        spent_transactions: mut rows,
        refunds,
        this_month,
    } = input;
    let current = CalendarMonth::of(today).map_err(|_| ForecastError::OutOfRange)?;
    if from > through || through > current {
        return Err(ForecastError::IncompleteInput);
    }
    let this_month = if through.next() >= current {
        let read = this_month.filter(|forecast| forecast.as_of == today);
        Some(ThisMonth::read(
            &read.ok_or(ForecastError::IncompleteInput)?,
        )?)
    } else {
        None
    };

    rows.sort_by_key(|row| (row.posted_on, row.transaction, row.category));
    let order: Vec<usize> = (0..rows.len()).collect();
    let (left, refunds_alone) = after_refunds(&rows, &order, |refund, charge| match refunds {
        RefundsUndo::AnyMonthThrough(day) if refund.posted_on <= day => true,
        _ => refund.posted_on.first_of_month() == charge.posted_on.first_of_month(),
    });

    let first = CalendarMonth::of(first_matched(from)).map_err(|_| ForecastError::OutOfRange)?;
    let mut closed = Vec::new();
    let mut month = first;
    while month <= through && month < current {
        closed.push(month);
        month = month.next();
    }
    let last_day = months_read(from, through, today).1;
    let bills = pairing::bills_between(&items, first.first_day(), last_day);
    let candidates = pairing::Candidates {
        items: &items,
        bills: &bills,
        rows: &rows,
        left: &left,
    };
    let paired = pairing::pair(candidates, &closed, this_month.as_ref());

    let paid = |at: usize, row: &SpentTransaction| {
        let by_forecast = this_month
            .as_ref()
            .is_some_and(|month| month.paid_with(row));
        if paired.used.contains(&at) || by_forecast {
            left.get(at).copied().unwrap_or_default()
        } else {
            0
        }
    };
    let mut pools = pools(
        &rows,
        &bills,
        &paired.seen,
        from..=through.min(last_closed(current)),
        paid,
    );
    if let Some(this_month) = this_month.filter(|_| through == current) {
        pools.extend(
            this_month
                .pools
                .into_iter()
                .map(|(key, pool)| ((current, key), pool)),
        );
    }
    let seen = bills
        .iter()
        .zip(&paired.seen)
        .filter_map(|(bill, &seen)| Some((occurrence_of(&items, bill)?, seen)))
        .collect();
    Ok(MonthsRecord {
        from,
        through,
        items,
        rows,
        seen,
        pools,
        refunds_alone,
    })
}

/// The month before `current`.
fn last_closed(current: CalendarMonth) -> CalendarMonth {
    let last_day = current.first_day().yesterday().ok();
    last_day
        .and_then(|day| CalendarMonth::of(day).ok())
        .unwrap_or(current)
}

/// What each of `months` spent and its bills left to the budgets: `paid` says how much of a
/// transaction paid a bill.
fn pools(
    rows: &[SpentTransaction],
    bills: &[Bill],
    seen: &[Seen],
    months: std::ops::RangeInclusive<CalendarMonth>,
    paid: impl Fn(usize, &SpentTransaction) -> i128,
) -> BTreeMap<(CalendarMonth, PoolKey), Pool> {
    let mut pools: BTreeMap<(CalendarMonth, PoolKey), Pool> = BTreeMap::new();
    for (at, row) in rows.iter().enumerate() {
        let Some(month) = CalendarMonth::of(row.posted_on)
            .ok()
            .filter(|month| months.contains(month))
        else {
            continue;
        };
        let pool = pools
            .entry((month, (row.category, row.currency)))
            .or_default();
        let spent = i128::from(row.spent_minor);
        pool.spent += spent;
        pool.on_budgets += spent - paid(at, row);
    }
    // By date, so that two bills claiming from too little share it the same way every time.
    for (bill, seen) in bills.iter().zip(seen) {
        if bill.settled == Some(SettlementKind::Paid)
            && *seen == Seen::Nothing
            && let Ok(month) = CalendarMonth::of(bill.on)
            && let Some(pool) = pools.get_mut(&(month, bill.key))
        {
            let claim = bill.amount.min(pool.on_budgets.max(0));
            pool.on_budgets -= claim;
            pool.claimed += claim;
        }
    }
    pools
}

impl MonthsRecord {
    /// Whether every month from `from` to `through` is in the record.
    pub(super) fn covers(&self, from: CalendarMonth, through: CalendarMonth) -> bool {
        self.from <= from && through <= self.through
    }

    /// What `month`'s bills leave to the budgets of `key`.
    pub(super) fn on_budgets(&self, month: CalendarMonth, key: PoolKey) -> i128 {
        self.pools
            .get(&(month, key))
            .map_or(0, |pool| pool.on_budgets)
    }

    /// What each category and currency spent in `month`.
    pub(super) fn spent_in(&self, month: CalendarMonth) -> BTreeMap<PoolKey, i128> {
        self.of(month, |pool| pool.spent).collect()
    }

    /// What the bills of `month` leave to the budgets, and where one settled as paid claimed some
    /// of it.
    pub(super) fn left_in(
        &self,
        month: CalendarMonth,
    ) -> (BTreeMap<PoolKey, i128>, BTreeSet<PoolKey>) {
        let claimed = self.of(month, |pool| pool.claimed);
        (
            self.of(month, |pool| pool.on_budgets).collect(),
            claimed
                .filter(|&(_, minor)| minor > 0)
                .map(|(key, _)| key)
                .collect(),
        )
    }

    fn of(
        &self,
        month: CalendarMonth,
        amount: impl Fn(&Pool) -> i128,
    ) -> impl Iterator<Item = (PoolKey, i128)> {
        self.pools
            .iter()
            .filter(move |((of, _), _)| *of == month)
            .map(move |(&(_, key), pool)| (key, amount(pool)))
    }

    /// What the record says of `bills`, those of `items` a forecast from `as_of`, a closed month's
    /// last day, looks at: one dated later is the next month's to say.
    pub(super) fn matching(&self, bills: &[Bill], items: &[ItemInput], as_of: Date) -> Matching {
        let looked_at = payments_read_from(as_of)..=as_of;
        Matching {
            seen: bills
                .iter()
                .map(|bill| {
                    occurrence_of(items, bill)
                        .filter(|&(_, on)| on <= as_of && bill.settled.is_none())
                        .and_then(|one| self.seen.get(&one).copied())
                        .unwrap_or(Seen::Nothing)
                })
                .collect(),
            taken: BTreeMap::new(),
            settled_charges: BTreeMap::new(),
            settled_payments: BTreeMap::new(),
            uncounted_refunds: self
                .refunds_alone
                .iter()
                .copied()
                .filter(|&at| {
                    let row = self.rows.get(at);
                    row.is_some_and(|row| looked_at.contains(&row.posted_on))
                })
                .collect(),
        }
    }

    /// What the bills and one-offs take from each month's spending before a budget has any of it,
    /// in the months asked for.
    ///
    /// # Errors
    /// [`ForecastError::OutOfRange`] when a total does not fit in `i64`.
    pub fn taken_by_bills(&self) -> Result<Vec<TakenByBills>, ForecastError> {
        self.pools
            .iter()
            .map(|(&(month, key), pool)| (month, key, pool.spent - pool.on_budgets))
            .filter(|&(_, _, minor)| minor != 0)
            .map(|(month, (category, currency), minor)| {
                Ok(TakenByBills {
                    month,
                    category,
                    amount: money(minor, currency)?,
                })
            })
            .collect()
    }
}
