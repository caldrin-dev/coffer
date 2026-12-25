//! Which accounts net worth counts over a period, and between which of their balances their
//! transactions are read.
//!
//! What net worth shows on a day is each account's latest balance by then, so the change shown
//! is what happened between two *balances*. A payment dated after the balance it would change
//! isn't in the change, and counting it would make a false loss of it: it belongs to the period
//! whose balance shows it. Periods that follow each other so never count one twice or miss it.

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::super::types::{AccountPoint, NetWorthReport, ReportAccount};
use super::types::{ChangeAccount, NetWorthChangeInput};
use crate::accounts::{AccountKind, BelongsTo, LiquidityClass};
use crate::future::is_loan;
use crate::ids::AccountId;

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

/// Where an account stands against net worth over the period. One that isn't here is outside:
/// not counted, or without a balance by the last day.
pub(super) enum Place<'a> {
    In(Box<Stay<'a>>),
    /// It had closed by the first day, so it holds nothing on either.
    ClosedBefore(Class),
}

impl Place<'_> {
    pub(super) fn class(&self) -> Class {
        match self {
            Self::In(stay) => stay.class,
            Self::ClosedBefore(class) => *class,
        }
    }
}

/// An account net worth counts on some day of the period.
pub(super) struct Stay<'a> {
    pub(super) holder: &'a ReportAccount,
    pub(super) details: ChangeAccount,
    pub(super) class: Class,
    /// The balance its movements start from: the first day's, or its first one.
    pub(super) start: i64,
    pub(super) counted_at_start: bool,
    /// The day of its first balance, when that is after the first day.
    pub(super) arrived_on: Option<Date>,
    /// The balance the last day shows.
    pub(super) end: i64,
    pub(super) counted_at_end: bool,
    /// The day of that balance.
    pub(super) end_on: Date,
    /// Linked transactions are its own after this day, and up to `until`.
    after: Date,
    until: Date,
    /// What each day counted, for the answer.
    pub(super) opening: Option<AccountPoint>,
    pub(super) closing: AccountPoint,
}

impl Stay<'_> {
    /// A transaction posted on `on` is part of what this account did in the period.
    pub(super) fn holds(&self, on: Date) -> bool {
        on > self.after && on <= self.until
    }

    /// It posted before the first balance, which already shows it.
    pub(super) fn is_early(&self, on: Date) -> bool {
        self.arrived_on.is_some_and(|arrived| on <= arrived)
    }

    /// It posted after the last balance, which doesn't show it. Only an account that closed
    /// holds such a transaction: what emptied it.
    pub(super) fn is_late(&self, on: Date) -> bool {
        on > self.end_on
    }
}

/// The place of each household account that has one, by what the two days' reports say of it.
pub(super) fn places<'a>(
    input: &'a NetWorthChangeInput,
    opening: &NetWorthReport,
    closing: &NetWorthReport,
) -> BTreeMap<AccountId, Place<'a>> {
    let (starts, ends) = (points_of(opening), points_of(closing));
    let first_on: BTreeMap<_, _> = input.report.first_on.iter().copied().collect();
    input
        .report
        .accounts
        .iter()
        .filter(|one| one.belongs_to == BelongsTo::Household)
        .filter_map(|holder| {
            let details = *input.details.get(&holder.id)?;
            let class = Class::of(holder.liquidity, details.kind);
            let closing = *ends.get(&holder.id)?;
            let opening = starts.get(&holder.id).copied();
            let (from, to) = (input.report.from, closing.on);
            if !closing.counted && holder.closed_on.is_some_and(|closed_on| closed_on <= from) {
                let counted_before = opening.is_some_and(|point| point.counted);
                if !counted_before {
                    return Some((holder.id, Place::ClosedBefore(class)));
                }
            }
            let (start, after, arrived_on) = match opening {
                Some(point) => (point.balance.minor_units, point.balance_on, None),
                None => (
                    details.first_balance?,
                    from,
                    Some(*first_on.get(&holder.id)?),
                ),
            };
            let stay = Stay {
                holder,
                details,
                class,
                start,
                counted_at_start: opening.is_some_and(|point| point.counted),
                arrived_on,
                end: closing.balance.minor_units,
                counted_at_end: closing.counted,
                end_on: closing.balance_on,
                after,
                until: if closing.counted {
                    closing.balance_on
                } else {
                    to
                },
                opening: opening.filter(|point| point.counted),
                closing,
            };
            Some((holder.id, Place::In(Box::new(stay))))
        })
        .collect()
}

/// Each account's value on the one day of `report`.
fn points_of(report: &NetWorthReport) -> BTreeMap<AccountId, AccountPoint> {
    report
        .accounts
        .iter()
        .filter_map(|series| Some((series.account, *series.points.last()?)))
        .collect()
}
