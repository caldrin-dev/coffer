//! How much of the transfers that reached or left investments without a link is saved.
//!
//! A contribution taken from pay and a move from checking that nobody linked look the same on
//! the investment. So such a transfer is saved only beyond what other accounts, in what they
//! can't explain themselves, could have sent or received.

use std::collections::{BTreeMap, BTreeSet};

use jiff::ToSpan as _;
use jiff::civil::Date;

use super::links::at_rate;
use super::pieces::{Flow, Settled, nearest_zero};
use super::stay::{Class, Place, Stay};
use super::types::{ChangeLine, ChangePosted, NetWorthChangeInput, UnexplainedReason};
use crate::fx::RateBook;
use crate::ids::AccountId;
use crate::money::{Currency, Money};
use crate::transactions::CategoryKind;
use crate::transfer_rate::RATE_TOLERANCE_PERCENT;

/// How many days around the period another account's side of a transfer is looked for: as many
/// as coffer looks for the other side of one to link.
pub const NEARBY_DAYS: i64 = 5;

/// More than any sum of amounts, and small enough to add up.
const NO_LIMIT: i128 = 1 << 100;
/// Compared at each day's rates, to find the day it is worth most.
const PROBE_MINOR: i64 = 1_000_000_000;

/// What an account may have sent or received, for a transfer elsewhere to be the other side of.
#[derive(Clone, Copy)]
struct Candidate {
    account: AccountId,
    currency: Currency,
    /// In its own currency.
    flow: Flow,
    /// The unlinked transfers of an investment. In one currency two of them already cancel out.
    sent: Flow,
}

/// Puts the unlinked transfers of each investment of `settled` in its pieces: as saved, or as
/// not explained as far as another account of `input` could be their other side.
pub(super) fn place_transfers(
    settled: &mut [(&Stay<'_>, Settled)],
    input: &NetWorthChangeInput,
    places: &BTreeMap<AccountId, Place<'_>>,
    last: Date,
) {
    let currencies: BTreeSet<Currency> = settled
        .iter()
        .filter(|(_, one)| one.sent.count > 0)
        .map(|(stay, _)| stay.holder.currency)
        .collect();
    if currencies.is_empty() {
        return;
    }
    let candidates = candidates(settled, input, places);
    for currency in currencies {
        place_in(settled, &candidates, currency, |from| {
            Reach::new(from, currency, input.report.from, last, &input.rates)
        });
    }
}

fn candidates(
    settled: &[(&Stay<'_>, Settled)],
    input: &NetWorthChangeInput,
    places: &BTreeMap<AccountId, Place<'_>>,
) -> Vec<Candidate> {
    let mut flows: BTreeMap<AccountId, (Flow, Flow)> = BTreeMap::new();
    for line in &input.lines {
        let class = places.get(&line.account).map(Place::class);
        if class.is_some() && may_be_a_side(line, class == Some(Class::Invested)) {
            let (flow, _) = flows.entry(line.account).or_default();
            flow.add(Flow::of(line));
        }
    }
    for (stay, one) in settled {
        let (flow, sent) = flows.entry(stay.holder.id).or_default();
        flow.add(one.untold);
        sent.add(one.sent);
    }
    let holders = input.report.accounts.iter();
    holders
        .filter_map(|holder| {
            let (flow, sent) = *flows.get(&holder.id)?;
            Some(Candidate {
                account: holder.id,
                currency: holder.currency,
                flow,
                sent,
            })
        })
        .collect()
}

/// Money that may have moved to or from another account. A transfer shown on an investment is
/// one of those being placed.
fn may_be_a_side(line: &ChangeLine, invested: bool) -> bool {
    match line.filed {
        None => true,
        Some(CategoryKind::Transfer) => {
            !invested || line.doubted || line.posted == ChangePosted::Nearby
        }
        Some(CategoryKind::Income | CategoryKind::Expense) => false,
    }
}

fn place_in<'a>(
    settled: &mut [(&Stay<'_>, Settled)],
    candidates: &[Candidate],
    currency: Currency,
    reach: impl Fn(Currency) -> Reach<'a>,
) {
    let mut reaches: BTreeMap<Currency, Reach<'a>> = BTreeMap::new();
    let (mut sources, mut targets) = (BTreeMap::new(), BTreeMap::new());
    for one in candidates {
        let mut flow = one.flow;
        if one.currency != currency {
            flow.add(one.sent);
            let reach = reaches
                .entry(one.currency)
                .or_insert_with(|| reach(one.currency));
            (flow.into, flow.out) = (reach.most(flow.into), -reach.most(-flow.out));
        }
        sources.insert(one.account, -flow.out);
        targets.insert(one.account, flow.into);
    }
    let sent = |pick: fn(Flow) -> i128| -> BTreeMap<AccountId, i128> {
        settled
            .iter()
            .filter(|(stay, one)| stay.holder.currency == currency && one.sent.count > 0)
            .map(|(stay, one)| (stay.holder.id, pick(one.sent)))
            .collect()
    };
    let (contributed, withdrawn) = (sent(|flow| flow.into), sent(|flow| -flow.out));
    let net = contributed.values().sum::<i128>() - withdrawn.values().sum::<i128>();
    let saved = nearest_zero(
        net - could_match(&contributed, &sources),
        net + could_match(&withdrawn, &targets),
    );

    let mut doubt = net - saved;
    let (moved, others) = if doubt > 0 {
        (&contributed, &sources)
    } else {
        (&withdrawn, &targets)
    };
    let every: i128 = others.values().sum();
    for (stay, one) in settled {
        let account = stay.holder.id;
        let Some(moved) = moved.get(&account) else {
            continue;
        };
        // No more than the other accounts could be the other side of.
        let most = (*moved).min(every - others.get(&account).unwrap_or(&0));
        let share = doubt.signum() * doubt.abs().min(most);
        doubt -= share;
        one.pieces.saved += one.sent.net() - share;
        if share != 0 {
            one.pieces
                .leave(UnexplainedReason::TransferNotLinked, share);
        }
    }
}

/// How much of `moved` can have its other side in `others`, both by account: an account is
/// never its own other side.
fn could_match(moved: &BTreeMap<AccountId, i128>, others: &BTreeMap<AccountId, i128>) -> i128 {
    let (all, every) = (moved.values().sum::<i128>(), others.values().sum::<i128>());
    moved
        .iter()
        .map(|(account, own)| all - own + every - others.get(account).unwrap_or(&0))
        .fold(all.min(every), i128::min)
}

/// What amounts of one currency can have become in another: at the best rate from the first to
/// the last day a side may have posted, and a bank's margin above it.
struct Reach<'a> {
    from: Currency,
    to: Currency,
    rates: &'a RateBook,
    /// `None` without a rate: then nothing bounds it.
    best_on: Option<Date>,
}

impl<'a> Reach<'a> {
    fn new(from: Currency, to: Currency, first: Date, last: Date, rates: &'a RateBook) -> Self {
        let first = first.saturating_sub(NEARBY_DAYS.days());
        let probe = Money {
            minor_units: PROBE_MINOR,
            currency: from,
        };
        let best = first
            .series(1.day())
            .take_while(|on| *on <= last)
            .filter_map(|on| Some((at_rate(probe, to, on, rates)?, on)))
            .max();
        Self {
            from,
            to,
            rates,
            best_on: best.map(|(_, on)| on),
        }
    }

    /// The most `minor`, which isn't negative, can have become.
    fn most(&self, minor: i128) -> i128 {
        if minor == 0 {
            return 0;
        }
        let at_best = || {
            let money = Money {
                minor_units: i64::try_from(minor).ok()?,
                currency: self.from,
            };
            at_rate(money, self.to, self.best_on?, self.rates)
        };
        at_best().map_or(NO_LIMIT, |most| {
            most + most * RATE_TOLERANCE_PERCENT / 100 + 1
        })
    }
}
