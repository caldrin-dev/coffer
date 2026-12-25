//! What each side of a transfer link means for net worth: money that only moved, money on its
//! way, or money that crossed net worth's own border.

use std::collections::BTreeMap;

use jiff::civil::Date;

use super::stay::{Class, Place};
use super::types::{ChangeLeg, ChangeLink};
use crate::fx::{Conversion, RateBook, convert};
use crate::ids::AccountId;
use crate::money::{Currency, Money};
use crate::transfer_rate::{CrossCurrencyLink, ROUNDING_ALLOWANCE_MINOR, RateCheck, check_rate};

/// What one side of a link is to the account it sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Meaning {
    /// The other side shows it too: together they come to nothing, but for what they are apart.
    Matched(Apart),
    /// The other account doesn't show it by the last day, or did by the first.
    OnItsWay,
    /// The other side shows it in another currency, at a rate of that day.
    Exchanged(Apart),
    /// As [`Self::Exchanged`], with no rate that says so.
    ExchangeNotChecked,
    /// The other account is outside net worth.
    Outside,
}

/// What one side has beyond the other, with its sign; nothing on the other side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Apart {
    pub(super) minor: i128,
    /// How much of it is filed as spending or income: a fee kept on the way.
    pub(super) filed: i128,
}

impl Apart {
    /// `minor`, of which as much is filed as `said` covers.
    fn new(minor: i128, said: i128) -> Self {
        let filed = if minor.signum() != said.signum() {
            0
        } else if minor.abs() < said.abs() {
            minor
        } else {
            said
        };
        Self { minor, filed }
    }
}

/// One side of a link that falls in its account's part of the period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct JudgedLeg {
    pub(super) on: Date,
    pub(super) minor: i128,
    pub(super) filed_minor: i128,
    pub(super) meaning: Meaning,
    /// It arrived on a loan from an account that isn't one, so it is spent on what the loan
    /// owes. The loan's side says it, since what it owes changes then.
    pub(super) pays_loan: bool,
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
            if !shows(own, places) {
                continue;
            }
            let is_loan = |leg: &ChangeLeg| class_of(leg, places) == Some(Class::Loan);
            let meaning = meaning(link, own, other, places, rates);
            judged.entry(own.account).or_default().push(JudgedLeg {
                on: own.on,
                minor: i128::from(own.amount.minor_units),
                filed_minor: i128::from(own.filed_minor),
                meaning,
                pays_loan: is_loan(own)
                    && own.amount.minor_units > 0
                    && meaning != Meaning::Outside
                    && !is_loan(other),
            });
        }
    }
    judged
}

/// When it moved is asked before what the accounts are, so a payment never looks like
/// spending in one month and like nothing in the next.
fn meaning(
    link: &ChangeLink,
    own: &ChangeLeg,
    other: &ChangeLeg,
    places: &BTreeMap<AccountId, Place<'_>>,
    rates: &RateBook,
) -> Meaning {
    let counts = places
        .get(&other.account)
        .is_some_and(|place| !place.had_closed_by(other.on));
    if !counts {
        return Meaning::Outside;
    }
    if !shows(other, places) {
        return Meaning::OnItsWay;
    }
    let [minor, others] = [own, other].map(|leg| i128::from(leg.amount.minor_units));
    if own.amount.currency == other.amount.currency {
        // What is left of the two is on the larger one, and has its sign.
        if minor.abs() <= others.abs() {
            return Meaning::Matched(Apart::default());
        }
        return Meaning::Matched(Apart::new(minor + others, said(own, places)));
    }
    let crossing = CrossCurrencyLink {
        link: link.link,
        outflow: link.outflow.amount,
        inflow: link.inflow.amount,
        outflow_on: link.outflow.on,
        inflow_on: link.inflow.on,
    };
    if !matches!(check_rate(&crossing, rates), RateCheck::Agrees { .. }) {
        return Meaning::ExchangeNotChecked;
    }
    // What the rates of the day don't say of the two is on the one that arrived.
    if minor < 0 {
        return Meaning::Exchanged(Apart::default());
    }
    let day = crossing.rate_day();
    let here = |left: Money| at_rate(left, own.amount.currency, day, rates);
    let Some(expected) = here(link.outflow.amount) else {
        return Meaning::ExchangeNotChecked;
    };
    let apart = minor + expected;
    if apart.abs() <= ROUNDING_ALLOWANCE_MINOR {
        return Meaning::Exchanged(Apart::default());
    }
    let said = if apart > 0 {
        said(own, places)
    } else {
        let fee = i64::try_from(said(other, places)).ok();
        let fee = fee.map(|minor_units| Money {
            minor_units,
            ..other.amount
        });
        fee.and_then(here).unwrap_or(0)
    };
    Meaning::Exchanged(Apart::new(apart, said))
}

/// `money` in `to` at the rates for `on`; `None` when there are none.
pub(super) fn at_rate(money: Money, to: Currency, on: Date, rates: &RateBook) -> Option<i128> {
    match convert(money.minor_units, money.currency, to, on, rates) {
        Conversion::Same { minor } | Conversion::Converted { minor, .. } => Some(i128::from(minor)),
        Conversion::Missing { .. } | Conversion::TooLarge => None,
    }
}

/// What the leg is filed as beyond a move, where filing says what was spent or came in.
fn said(leg: &ChangeLeg, places: &BTreeMap<AccountId, Place<'_>>) -> i128 {
    if class_of(leg, places) == Some(Class::Everyday) {
        i128::from(leg.filed_minor)
    } else {
        0
    }
}

fn class_of(leg: &ChangeLeg, places: &BTreeMap<AccountId, Place<'_>>) -> Option<Class> {
    places.get(&leg.account).map(Place::class)
}

/// The balances of the leg's account show it in this period.
fn shows(leg: &ChangeLeg, places: &BTreeMap<AccountId, Place<'_>>) -> bool {
    !leg.pending && matches!(places.get(&leg.account), Some(Place::In(stay)) if stay.holds(leg.on))
}
