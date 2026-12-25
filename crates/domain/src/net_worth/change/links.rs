//! What each side of a transfer link means for net worth: money that only moved, money sent to
//! a loan, or money that crossed net worth's own border.

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::stay::{Class, Place};
use super::types::{ChangeLeg, ChangeLink};
use crate::fx::RateBook;
use crate::ids::AccountId;
use crate::transfer_rate::{CrossCurrencyLink, RateCheck, check_rate};

/// What one side of a link is to the account it sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Meaning {
    /// The other side shows it too: together they come to nothing, but for `difference`.
    Matched {
        /// What this side is larger by than the other, with this side's sign.
        difference: i64,
    },
    /// The other account doesn't show it by the last day, or did by the first.
    OnItsWay,
    /// The other side shows it in another currency, at a rate of that day.
    Exchanged,
    /// As [`Self::Exchanged`], with no rate that says so.
    ExchangeNotChecked,
    /// It went to a loan.
    SentToLoan,
    /// It is on the loan itself: a payment that arrived, or one loan paying off another. It is
    /// the change of what the loan owes, and what paid it is [`Self::SentToLoan`].
    OfTheLoan,
    /// The other account is outside net worth.
    Outside,
}

/// One side of a link that falls in its account's part of the period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct JudgedLeg {
    pub(super) on: Date,
    pub(super) minor: i64,
    pub(super) filed_minor: i64,
    pub(super) meaning: Meaning,
}

/// The sides the accounts' balances show in this period, by the account each sits on.
pub(super) fn judge(
    links: &[ChangeLink],
    places: &BTreeMap<AccountId, Place<'_>>,
    rates: &RateBook,
) -> BTreeMap<AccountId, Vec<JudgedLeg>> {
    let mut judged: BTreeMap<AccountId, Vec<JudgedLeg>> = BTreeMap::new();
    for link in links {
        for (own, other) in [(&link.outflow, &link.inflow), (&link.inflow, &link.outflow)] {
            let Some(meaning) = meaning(link, own, other, places, rates) else {
                continue;
            };
            judged.entry(own.account).or_default().push(JudgedLeg {
                on: own.on,
                minor: own.amount.minor_units,
                filed_minor: own.filed_minor,
                meaning,
            });
        }
    }
    judged
}

fn meaning(
    link: &ChangeLink,
    own: &ChangeLeg,
    other: &ChangeLeg,
    places: &BTreeMap<AccountId, Place<'_>>,
    rates: &RateBook,
) -> Option<Meaning> {
    if !shows(own, places) {
        return None;
    }
    let class = places.get(&own.account)?.class();
    let Some(partner) = places.get(&other.account).map(Place::class) else {
        return Some(Meaning::Outside);
    };
    let leaves = own.amount.minor_units < 0;
    match (class, partner) {
        (Class::Loan, Class::Loan) => return Some(Meaning::OfTheLoan),
        (Class::Loan, _) if !leaves => return Some(Meaning::OfTheLoan),
        (_, Class::Loan) if leaves => return Some(Meaning::SentToLoan),
        _ => {}
    }
    if !shows(other, places) {
        return Some(Meaning::OnItsWay);
    }
    if own.amount.currency == other.amount.currency {
        let sum = i128::from(own.amount.minor_units) + i128::from(other.amount.minor_units);
        // What is left of the two has the sign of the larger one, and no more than its size.
        let is_larger =
            own.amount.minor_units.unsigned_abs() > other.amount.minor_units.unsigned_abs();
        let difference = if is_larger {
            i64::try_from(sum).unwrap_or(0)
        } else {
            0
        };
        return Some(Meaning::Matched { difference });
    }
    let crossing = CrossCurrencyLink {
        link: link.link,
        outflow: link.outflow.amount,
        inflow: link.inflow.amount,
        outflow_on: link.outflow.on,
        inflow_on: link.inflow.on,
    };
    Some(match check_rate(&crossing, rates) {
        RateCheck::Agrees { .. } => Meaning::Exchanged,
        RateCheck::Mismatch(_) | RateCheck::NotChecked => Meaning::ExchangeNotChecked,
    })
}

/// The balances of the leg's account show it in this period.
fn shows(leg: &ChangeLeg, places: &BTreeMap<AccountId, Place<'_>>) -> bool {
    !leg.pending && matches!(places.get(&leg.account), Some(Place::In(stay)) if stay.holds(leg.on))
}
