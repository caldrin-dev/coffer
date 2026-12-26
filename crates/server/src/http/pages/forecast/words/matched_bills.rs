//! The cautions about bills that read each one's payments and answers (bill matching design §8).

use coffer_domain::bills::BillSaid;
use coffer_domain::forecast::{Caution, LineSource, UnpaidBillCandidates, UnpaidBills};
use coffer_domain::money::Money;
use jiff::civil::Date;

use super::Names;
use crate::http::pages::amounts::{day, magnitude};

/// The sentence of one of these cautions, and nothing for any other: `caution_sentence`, whose
/// `match` names every kind, sends only these here, and the tests read a sample of each.
pub(super) fn sentence(caution: &Caution, names: &Names<'_>) -> String {
    match caution {
        Caution::BillUnpaid {
            item,
            dates,
            first_on,
            amounts,
            may_be_paid_by: payments,
        } => unpaid(names, *item, (*dates, *first_on), amounts, payments),
        Caution::BillMatchingFailed { item, since } => matching_failed(names, *item, *since),
        Caution::BillClosedByAgent {
            item,
            on,
            said,
            amount,
        } => closed_by_agent(names, *item, *on, *said, *amount),
        _ => String::new(),
    }
}

/// An item's open bills: how many since when, what they come to and what may have paid them.
fn unpaid(
    names: &Names<'_>,
    item: LineSource,
    (dates, first_on): (u32, Date),
    amounts: &[UnpaidBills],
    payments: &UnpaidBillCandidates,
) -> String {
    let name = names.item(item).unwrap_or("A bill");
    let since = day(first_on);
    let mut said = vec![if dates == 1 {
        format!("{name} has been unpaid since {since}.")
    } else {
        format!("{name} has {dates} unpaid dates, the first on {since}.")
    }];
    said.extend(amounts.iter().map(left));
    let shown = u32::try_from(payments.shown.len()).unwrap_or(u32::MAX);
    match shown.saturating_add(payments.others) {
        0 => {}
        1 => said.push("There is 1 payment that may be for it.".to_owned()),
        count => said.push(format!("There are {count} payments that may be for it.")),
    }
    said.join(" ")
}

fn left(amount: &UnpaidBills) -> String {
    let (all, held) = (magnitude(amount.left), magnitude(amount.held));
    if amount.no_longer_held.minor_units == 0 {
        return format!("Of {all} left to pay, {held} still counts as needed.");
    }
    format!(
        "Of {all} left to pay, {held} still counts as needed, and {} no longer does, since it was \
         due too long ago.",
        magnitude(amount.no_longer_held),
    )
}

/// An item whose payments coffer couldn't match.
fn matching_failed(names: &Names<'_>, item: LineSource, since: Option<Date>) -> String {
    let since = since.map_or_else(
        || " yet".to_owned(),
        |since| format!(" since {}", day(since)),
    );
    format!(
        "Coffer hasn't been able to match payments with {}{since}, so its unpaid bills all count \
         as needed, however old. It will try again by itself.",
        names.item(item).unwrap_or("a bill"),
    )
}

/// A bill that an agent's word closed, with `amount` that no payment paid.
fn closed_by_agent(
    names: &Names<'_>,
    item: LineSource,
    on: Date,
    said: BillSaid,
    amount: Money,
) -> String {
    let what = match said {
        BillSaid::PaidInFull => "was paid in full",
        BillSaid::PaidAnotherWay => "was paid another way",
        BillSaid::Skipped => "was skipped",
        BillSaid::StillOwed => "is still owed",
    };
    format!(
        "An agent said that {}, due on {}, {what}. No payment was seen for {} of it, which no \
         longer counts as needed. If that isn't right, take back what the agent said.",
        names.item(item).unwrap_or("a bill"),
        day(on),
        magnitude(amount),
    )
}
