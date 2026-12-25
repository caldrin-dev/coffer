//! Which accounts net worth counts over a period, and between which of their balances their
//! transactions are read.
//!
//! What net worth shows on a day is each account's latest balance by then, so the change shown
//! is what happened between two *balances*. A payment dated after the balance it would change
//! isn't in the change, and counting it would make a false loss of it: it belongs to the period
//! whose balance shows it. Periods that follow each other so never count one twice or miss it.

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::super::daily::DailyValue;
use super::super::report::counts_while_open;
use super::super::types::ReportAccount;
use super::types::{ChangeAccount, NetWorthChangeInput};
use crate::accounts::{AccountKind, BelongsTo, LiquidityClass};
use crate::future::is_loan;
use crate::ids::AccountId;
use crate::money::Money;

/// What an account is, for saying why it moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    /// Cash and cards.
    Everyday,
    Invested,
    /// Homes, vehicles and the like, whose value somebody enters.
    Valued,
    Loan,
}

impl Class {
    fn of(liquidity: LiquidityClass, kind: AccountKind) -> Self {
        if is_loan(liquidity, kind) {
            return Self::Loan;
        }
        match liquidity {
            LiquidityClass::Invested => Self::Invested,
            LiquidityClass::Illiquid => Self::Valued,
            LiquidityClass::Cash
            | LiquidityClass::ShortTermLiability
            | LiquidityClass::LongTermLiability => Self::Everyday,
        }
    }
}

/// The days between which one account's transactions are part of a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeWindow {
    /// The day of the balance the change starts from; the first day of the change, for an
    /// account that has no balance by then.
    pub after: Date,
    /// The day of its first balance, when that is after the first day. That balance shows what
    /// posted by then.
    pub arrived_on: Option<Date>,
    /// The day of the last balance that counts here.
    pub shown: Date,
    /// The last day that counts: `shown` or, for an account that closed since, its closing
    /// day, so that what emptied it is seen.
    pub until: Date,
    /// It stopped counting by the last day.
    pub closed: bool,
}

/// What the change from the end of `from` to the end of `last` reads of `account`, by its
/// `rows`: those of the two days and, when it had closed by the last, of the first day since,
/// after `from`, that it owed nothing. `None` when it has no balance by the last day, or
/// counted on neither side of its closing.
#[must_use]
pub fn change_window(
    (from, last): (Date, Date),
    account: AccountId,
    closed_on: Option<Date>,
    first_on: Option<Date>,
    rows: &[DailyValue],
) -> Option<ChangeWindow> {
    let (opening, end) = ends((from, last), account, closed_on, rows)?;
    let closed = !counts_while_open(closed_on, end);
    let counted_before = opening.is_some_and(|row| counts_while_open(closed_on, row));
    // Without a balance by its closing day it never counted.
    let never = |closed_on| closed_on <= from || first_on.is_none_or(|first| first > closed_on);
    if closed && !counted_before && closed_on.is_some_and(never) {
        return None;
    }
    let (after, arrived_on) = match opening {
        Some(row) => (row.balance_on, None),
        None => (from, Some(first_on?)),
    };
    let shown = end.balance_on;
    let until = closed_on
        .filter(|_| closed)
        .map_or(shown, |on| on.max(shown));
    Some(ChangeWindow {
        after,
        arrived_on,
        shown,
        until,
        closed,
    })
}

/// The rows the change starts from, if any, and ends at. An account that closed ends on its
/// closing day or, when it still owed then, on the day that was paid: a balance entered since
/// isn't what it closed with.
fn ends(
    (from, last): (Date, Date),
    account: AccountId,
    closed_on: Option<Date>,
    rows: &[DailyValue],
) -> Option<(Option<&DailyValue>, &DailyValue)> {
    let own = || rows.iter().filter(|row| row.account == account);
    let row = |on: Date| own().find(|row| row.on == on);
    let latest = row(last)?;
    let end = if counts_while_open(closed_on, latest) {
        latest
    } else {
        own()
            .filter(|row| row.on > from && row.on <= last && !counts_while_open(closed_on, row))
            .min_by_key(|row| row.on)
            .unwrap_or(latest)
    };
    Some((row(from), end))
}

/// Where an account stands against net worth over the period. One that isn't here is outside:
/// net worth never counts it.
pub(super) enum Place<'a> {
    In(Box<Stay<'a>>),
    /// Net worth counts it, on neither day: it waits for its first balance, or had closed.
    NotShown {
        class: Class,
        closed_on: Option<Date>,
    },
}

impl Place<'_> {
    pub(super) fn class(&self) -> Class {
        match self {
            Self::In(stay) => stay.class,
            Self::NotShown { class, .. } => *class,
        }
    }

    /// It had stopped counting before `on`, so net worth never shows what posted then.
    pub(super) fn had_closed_by(&self, on: Date) -> bool {
        match self {
            Self::In(stay) => stay.window.closed && on > stay.window.until,
            Self::NotShown { closed_on, .. } => closed_on.is_some_and(|closed_on| on > closed_on),
        }
    }
}

/// An account net worth counts on some day of the period.
pub(super) struct Stay<'a> {
    pub(super) holder: &'a ReportAccount,
    pub(super) details: ChangeAccount,
    pub(super) class: Class,
    pub(super) window: ChangeWindow,
    /// The balance its movements start from: the first day's, or its first one.
    pub(super) start: i64,
    /// The balance they end at.
    pub(super) end: i64,
    /// What each day counted, for the answer.
    pub(super) opening: Option<Money>,
    pub(super) closing: Option<Money>,
}

impl Stay<'_> {
    /// A transaction posted on `on` is part of what this account did in the period.
    pub(super) fn holds(&self, on: Date) -> bool {
        on > self.window.after && on <= self.window.until
    }

    /// It posted before the first balance, which already shows it.
    pub(super) fn is_early(&self, on: Date) -> bool {
        self.window.arrived_on.is_some_and(|arrived| on <= arrived)
    }

    /// Its transactions are known, for some of the period at least.
    pub(super) fn is_covered(&self) -> bool {
        let first_on = self.details.first_payment_on;
        first_on.is_some_and(|first_on| first_on <= self.window.until)
    }
}

/// The place of each account net worth counts, over the period that ends on `last`.
pub(super) fn places(input: &NetWorthChangeInput, last: Date) -> BTreeMap<AccountId, Place<'_>> {
    let first_on: BTreeMap<_, _> = input.report.first_on.iter().copied().collect();
    input
        .report
        .accounts
        .iter()
        .filter(|one| one.belongs_to == BelongsTo::Household && one.include_in_net_worth)
        .filter_map(|holder| {
            let first_on = first_on.get(&holder.id).copied();
            Some((holder.id, place(input, holder, first_on, last)?))
        })
        .collect()
}

fn place<'a>(
    input: &NetWorthChangeInput,
    holder: &'a ReportAccount,
    first_on: Option<Date>,
    last: Date,
) -> Option<Place<'a>> {
    let details = *input.details.get(&holder.id)?;
    let class = Class::of(holder.liquidity, details.kind);
    let (days, closed_on) = ((input.report.from, last), holder.closed_on);
    let rows = &input.report.rows;
    let Some(window) = change_window(days, holder.id, closed_on, first_on, rows) else {
        let closed_on = closed_on.filter(|closed_on| *closed_on <= last);
        return Some(Place::NotShown { class, closed_on });
    };
    let (opening, end) = ends(days, holder.id, closed_on, rows)?;
    let start = match opening {
        Some(row) => row.balance_minor,
        None => details.first_balance?,
    };
    let counted = |row: &DailyValue| {
        counts_while_open(closed_on, row).then_some(Money {
            minor_units: row.balance_minor,
            currency: holder.currency,
        })
    };
    Some(Place::In(Box::new(Stay {
        holder,
        details,
        class,
        window,
        start,
        end: end.balance_minor,
        opening: opening.and_then(counted),
        closing: counted(end),
    })))
}
