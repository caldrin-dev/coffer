//! Why net worth moved between two days, and what was paid into investments against what they
//! earned (the app API design §7.4).
//!
//! The two totals are those of [`net_worth_report`] on the two days. Each account's change is
//! cut in pieces in its own currency (`pieces.rs`), which add up to it exactly. A part never
//! holds what isn't known: that is a piece of its own, under the account and the reason. Where
//! only the bounds of an amount are known, the part takes the one nearest zero. The pieces are
//! added per currency, then each sum is converted once at the last day's rate. What the rates
//! themselves did is what is left of the change shown.

mod links;
mod pieces;
mod stay;
mod types;
mod unlinked;

use std::collections::BTreeMap;

use jiff::civil::Date;

pub use stay::{ChangeWindow, change_window};
pub use types::{
    ChangeAccount, ChangeLeg, ChangeLine, ChangeLink, ChangePosted, CurrencyChange,
    InvestmentChange, InvestmentsChange, InvestmentsTotal, NetWorthChange, NetWorthChangeCaution,
    NetWorthChangeInput, NetWorthChangeParts, NetWorthDay, UnexplainedAmount, UnexplainedReason,
};
pub use unlinked::NEARBY_DAYS;

use self::pieces::{Pieces, Settled, Split, settle};
use self::stay::{Class, Place, Stay, places};
use super::periods::NetWorthInterval;
use super::report::{missing_reason, money, net_worth_report};
use super::types::{NetWorthBlocker, NetWorthError, NetWorthInput, NetWorthReport, NetWorthStatus};
use crate::accounts::BelongsTo;
use crate::fx::{Conversion, convert};
use crate::ids::AccountId;
use crate::money::{Currency, Money};

/// What everything in one currency comes to.
#[derive(Default)]
struct InCurrency {
    pieces: Pieces,
    /// Of investments alone, whose `earned` is that of `pieces`.
    paid_in: i128,
    not_split: i128,
    investments_added_or_closed: i128,
}

/// What the accounts net worth counts did, before anything is converted.
#[derive(Default)]
struct Moved {
    by_currency: BTreeMap<Currency, InCurrency>,
    unexplained: Vec<UnexplainedAmount>,
    investments: Vec<InvestmentChange>,
    cautions: Vec<NetWorthChangeCaution>,
}

/// Why net worth moved from the end of `input.report.from` to the end of its last day: the
/// earliest of `to`, today and `through`.
///
/// # Errors
/// [`NetWorthError::RangeInverted`] for a range that starts after it ends or after today, and
/// [`NetWorthError::OutOfRange`] when a sum does not fit in `i64`.
pub fn net_worth_change(input: &NetWorthChangeInput) -> Result<NetWorthChange, NetWorthError> {
    let asked = &input.report;
    let answerable = asked.to.min(asked.today);
    if asked.from > answerable {
        return Err(NetWorthError::RangeInverted);
    }
    let last = answerable
        .min(asked.through.unwrap_or(answerable))
        .max(asked.from);
    let opening = on_one_day(asked, asked.from, asked.from)?;
    let closing = on_one_day(asked, last, asked.to)?;

    // A day without all its values has no change to explain, in any currency.
    let whole =
        has_every_value(asked, &opening, asked.from) && has_every_value(asked, &closing, last);
    let moved = if whole {
        moved(input, last)?
    } else {
        Moved::default()
    };
    let mut cautions = moved.cautions;
    let mut change = None;
    let mut investments_total = None;
    if let (Some(display), Some(total)) = (
        asked.display,
        whole.then(|| change_of(&opening, &closing)).flatten(),
    ) {
        match converted(input, &moved.by_currency, display, last, total)? {
            Ok((parts, of_investments)) => {
                change = Some(parts);
                investments_total = (!moved.investments.is_empty()).then_some(of_investments);
            }
            Err(currency) => cautions.push(NetWorthChangeCaution::RateMissing {
                currency,
                reason: missing_reason(currency, asked),
            }),
        }
    }

    let (opening_day, closing_day) = (day_of(&opening, asked.from), day_of(&closing, last));
    let blockers = blockers(&opening, &closing);
    let status = if change.is_none() || !blockers.is_empty() {
        NetWorthStatus::Unavailable
    } else if moved.unexplained.is_empty()
        && cautions.is_empty()
        && opening_day.cautions.is_empty()
        && closing_day.cautions.is_empty()
    {
        NetWorthStatus::Firm
    } else {
        NetWorthStatus::Provisional
    };
    let investments_status = if investments_total.is_none() {
        NetWorthStatus::Unavailable
    } else if moved
        .investments
        .iter()
        .all(|one| one.status == NetWorthStatus::Firm)
    {
        NetWorthStatus::Firm
    } else {
        NetWorthStatus::Provisional
    };
    Ok(NetWorthChange {
        display_currency: asked.display,
        through: asked.through.filter(|_| !asked.rebuild_needed),
        status,
        opening: opening_day,
        closing: closing_day,
        change,
        by_currency: moved
            .by_currency
            .iter()
            .map(|(currency, sums)| in_one_currency(*currency, &sums.pieces))
            .collect::<Result<_, _>>()?,
        unexplained: moved.unexplained,
        investments: InvestmentsChange {
            status: investments_status,
            total: investments_total,
            accounts: moved.investments,
        },
        blockers,
        cautions,
    })
}

/// The report of `on` alone, as asked up to `to`: a `to` past the last day filled is said
/// there. Its buckets are left out, being no part of net worth.
fn on_one_day(asked: &NetWorthInput, on: Date, to: Date) -> Result<NetWorthReport, NetWorthError> {
    let input = NetWorthInput {
        from: on,
        to,
        interval: NetWorthInterval::Month,
        account_points: true,
        ..asked.clone()
    };
    net_worth_report(&input)
}

/// The report of `on` could be made, and no account lacks its value though it had one before.
/// By the rows themselves: the report has no point for a day when everything had closed.
fn has_every_value(asked: &NetWorthInput, report: &NetWorthReport, on: Date) -> bool {
    let had_one = |account: AccountId| {
        let mut firsts = asked.first_on.iter();
        firsts.any(|(id, first)| *id == account && *first <= on)
    };
    let is_valued = |account: AccountId| {
        let mut rows = asked.rows.iter();
        rows.any(|row| row.account == account && row.on == on)
    };
    !report.blockers.contains(&NetWorthBlocker::Rebuilding)
        && report.through.is_some_and(|through| through >= on)
        && asked
            .accounts
            .iter()
            .filter(|one| one.belongs_to == BelongsTo::Household && one.include_in_net_worth)
            .all(|one| !had_one(one.id) || is_valued(one.id))
}

/// Nothing counts on the day of `report`, though it could be made.
fn nothing_counted(report: &NetWorthReport) -> bool {
    report
        .blockers
        .contains(&NetWorthBlocker::NoCountedAccounts)
}

/// The closing total less the opening one, where nothing counted is zero; `None` when a total
/// is missing or nothing counted on either day.
fn change_of(opening: &NetWorthReport, closing: &NetWorthReport) -> Option<i128> {
    if nothing_counted(opening) && nothing_counted(closing) {
        return None;
    }
    let total = |report: &NetWorthReport| {
        if nothing_counted(report) {
            return Some(0);
        }
        let total = report.points.last()?.total?;
        Some(i128::from(total.minor_units))
    };
    Some(total(closing)? - total(opening)?)
}

fn day_of(report: &NetWorthReport, on: Date) -> NetWorthDay {
    let point = report.points.last();
    NetWorthDay {
        on,
        total: point.and_then(|point| point.total),
        nothing_counted: nothing_counted(report),
        manual_rate: point.is_some_and(|point| point.manual_rate),
        cautions: report.cautions.clone(),
    }
}

/// What blocks both days: nothing counting on one of them only means everything arrived or
/// closed between them.
fn blockers(opening: &NetWorthReport, closing: &NetWorthReport) -> Vec<NetWorthBlocker> {
    closing
        .blockers
        .iter()
        .copied()
        .filter(|blocker| opening.blockers.contains(blocker))
        .collect()
}

fn moved(input: &NetWorthChangeInput, last: Date) -> Result<Moved, NetWorthError> {
    let places = places(input, last);
    let legs = links::judge(&input.links, &places, &input.rates);
    let mut lines: BTreeMap<AccountId, Vec<ChangeLine>> = BTreeMap::new();
    for line in &input.lines {
        lines.entry(line.account).or_default().push(*line);
    }
    let lines_of = |account| lines.get(&account).map_or(&[][..], Vec::as_slice);
    // In the accounts' own order, as every other list of them.
    let mut settled: Vec<(&Stay<'_>, Settled)> = Vec::new();
    for account in &input.report.accounts {
        if let Some(Place::In(stay)) = places.get(&account.id) {
            let legs = legs.get(&account.id).map_or(&[][..], Vec::as_slice);
            settled.push((stay, settle(stay, lines_of(account.id), legs)));
        }
    }
    unlinked::place_transfers(&mut settled, input, &places, last);

    let mut moved = Moved::default();
    for (stay, one) in &settled {
        let account = stay.holder;
        let cautions = cautions_of(stay, lines_of(account.id), input.report.from);
        for (&reason, &minor) in &one.pieces.unexplained {
            moved.unexplained.push(UnexplainedAmount {
                account: account.id,
                reason,
                amount: money(minor, account.currency)?,
            });
        }
        let sums = moved.by_currency.entry(account.currency).or_default();
        sums.pieces.add(&one.pieces);
        if stay.class == Class::Invested {
            let answer = investment(stay, one, !cautions.is_empty())?;
            sums.paid_in += one.split.map_or(0, |split| split.paid_in);
            sums.not_split += i128::from(answer.not_split.minor_units);
            sums.investments_added_or_closed += one.pieces.added_or_closed;
            moved.investments.push(answer);
        }
        moved.cautions.extend(cautions);
    }
    Ok(moved)
}

fn investment(
    stay: &Stay<'_>,
    settled: &Settled,
    has_cautions: bool,
) -> Result<InvestmentChange, NetWorthError> {
    let currency = stay.holder.currency;
    let (split, added) = (settled.split, settled.pieces.added_or_closed);
    let is_open = |split: &Split| split.earned_from != split.earned_to;
    let shown = |split: Option<Split>, part: fn(&Split) -> i128| {
        let part = split.as_ref().map(part);
        part.map(|minor| money(minor, currency)).transpose()
    };
    let status = match &split {
        None => NetWorthStatus::Unavailable,
        Some(split) if is_open(split) || has_cautions => NetWorthStatus::Provisional,
        Some(_) => NetWorthStatus::Firm,
    };
    let minor = |balance: Option<Money>| balance.map_or(0, |one| i128::from(one.minor_units));
    let change = minor(stay.closing) - minor(stay.opening);
    let said = split.map_or(0, |split| split.paid_in + split.earned);
    Ok(InvestmentChange {
        account: stay.holder.id,
        name: stay.holder.name.clone(),
        status,
        opening: stay.opening,
        closing: stay.closing,
        change: money(change, currency)?,
        paid_in: shown(split, |split| split.paid_in)?,
        earned: shown(split, |split| split.earned)?,
        earned_from: shown(split.filter(is_open), |split| split.earned_from)?,
        earned_to: shown(split.filter(is_open), |split| split.earned_to)?,
        not_split: money(change - said - added, currency)?,
        not_filed_count: split.map_or(0, |split| split.not_filed_count),
        added_or_closed: money(added, currency)?,
    })
}

/// What stops an account's part being firm, whatever its amounts.
fn cautions_of(stay: &Stay<'_>, lines: &[ChangeLine], from: Date) -> Vec<NetWorthChangeCaution> {
    let account = stay.holder.id;
    let mut cautions = Vec::new();
    let split_by_payments = matches!(stay.class, Class::Everyday | Class::Invested);
    if let Some(first_on) = stay.details.first_payment_on
        && split_by_payments
        && stay.is_covered()
        && stay.opening.is_some()
        && first_on > from
    {
        cautions.push(NetWorthChangeCaution::TransactionsBeginLate { account, first_on });
    }
    let doubted = |line: &ChangeLine| line.doubted && line.posted != ChangePosted::Nearby;
    if split_by_payments && lines.iter().any(doubted) {
        cautions.push(NetWorthChangeCaution::PossibleDuplicate { account });
    }
    if stay.details.posted_since {
        cautions.push(match stay.holder.closed_on.filter(|_| stay.window.closed) {
            Some(closed_on) => NetWorthChangeCaution::PostedAfterClosing { account, closed_on },
            None => NetWorthChangeCaution::BalanceBehind {
                account,
                balance_on: stay.window.shown,
            },
        });
    }
    cautions
}

/// `sums` in the display currency at the rates of `on`, or the first currency with no rate
/// then. `total` is the change shown, so what is left of it is what the rates did.
fn converted(
    input: &NetWorthChangeInput,
    sums: &BTreeMap<Currency, InCurrency>,
    display: Currency,
    on: Date,
    total: i128,
) -> Result<Result<(NetWorthChangeParts, InvestmentsTotal), Currency>, NetWorthError> {
    let mut all = InCurrency::default();
    let mut not_explained = 0_i128;
    for (&currency, one) in sums {
        for (into, minor) in [
            (&mut all.pieces.saved, one.pieces.saved),
            (&mut all.pieces.paid_down, one.pieces.paid_down),
            (&mut all.pieces.earned, one.pieces.earned),
            (&mut all.pieces.revalued, one.pieces.revalued),
            (&mut all.pieces.added_or_closed, one.pieces.added_or_closed),
            (&mut all.pieces.on_its_way, one.pieces.on_its_way),
            (&mut not_explained, one.pieces.not_explained()),
            (&mut all.paid_in, one.paid_in),
            (&mut all.not_split, one.not_split),
            (
                &mut all.investments_added_or_closed,
                one.investments_added_or_closed,
            ),
        ] {
            if minor == 0 {
                continue;
            }
            let minor = i64::try_from(minor).map_err(|_| NetWorthError::OutOfRange)?;
            match convert(minor, currency, display, on, &input.rates) {
                Conversion::Same { minor } | Conversion::Converted { minor, .. } => {
                    *into += i128::from(minor);
                }
                Conversion::Missing { .. } => return Ok(Err(currency)),
                Conversion::TooLarge => return Err(NetWorthError::OutOfRange),
            }
        }
    }
    let but_rates = all.pieces.total() + not_explained;
    let shown = |minor| money(minor, display);
    let parts = NetWorthChangeParts {
        total: shown(total)?,
        saved: shown(all.pieces.saved)?,
        paid_down: shown(all.pieces.paid_down)?,
        earned: shown(all.pieces.earned)?,
        revalued: shown(all.pieces.revalued)?,
        exchange_rates: shown(total - but_rates)?,
        added_or_closed: shown(all.pieces.added_or_closed)?,
        on_its_way: shown(all.pieces.on_its_way)?,
        not_explained: shown(not_explained)?,
    };
    let added_or_closed = all.investments_added_or_closed;
    let investments = InvestmentsTotal {
        change: shown(all.paid_in + all.pieces.earned + all.not_split + added_or_closed)?,
        paid_in: shown(all.paid_in)?,
        earned: shown(all.pieces.earned)?,
        not_split: shown(all.not_split)?,
        added_or_closed: shown(added_or_closed)?,
    };
    Ok(Ok((parts, investments)))
}

fn in_one_currency(currency: Currency, pieces: &Pieces) -> Result<CurrencyChange, NetWorthError> {
    let shown = |minor| money(minor, currency);
    Ok(CurrencyChange {
        total: shown(pieces.total())?,
        saved: shown(pieces.saved)?,
        paid_down: shown(pieces.paid_down)?,
        earned: shown(pieces.earned)?,
        revalued: shown(pieces.revalued)?,
        exchanged: shown(pieces.exchanged)?,
        added_or_closed: shown(pieces.added_or_closed)?,
        on_its_way: shown(pieces.on_its_way)?,
        not_explained: shown(pieces.not_explained())?,
    })
}
