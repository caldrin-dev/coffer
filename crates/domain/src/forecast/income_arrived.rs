//! Which planned income has already arrived (spec §8.9 R9d). A salary dated Monday and paid the
//! Friday before is in the balance, so the forecast and the cash projection must not add it again:
//! both read this one rule, through the shared reduction.
//!
//! It pairs deposits with occurrences by date as the record of closed months pairs payments with
//! bills (R9c), but reads amounts its own way. For a bill, taking a transaction for its payment
//! raises the surplus, so a refund undoes it and a larger charge isn't it. For income it lowers the
//! line, so a larger deposit is the pay, and only one taken back whole is not. What stays in doubt
//! still counts, and [`due_soon`] says so.

use std::collections::BTreeSet;

use jiff::Span;
use jiff::civil::Date;

use super::bill_matching::{BILL_EARLY_PAYMENT_DAYS, bills_looked_at_from, close_enough};
use super::lines::not_counted;
use super::reduction::ItemAdjustment;
use super::{
    Caution, ForecastError, ForecastInput, ItemInput, LineSource, OccurrencePayment, PaidBy,
    ReceivedTransaction, money,
};
use crate::ids::AccountId;
use crate::plan::PlanDirection;

/// How many days before its date planned income may arrive, and how many after a deposit is still
/// an occurrence's: the week a bill may be paid early.
const INCOME_EARLY_DAYS: i64 = BILL_EARLY_PAYMENT_DAYS;

/// How much of the amount planned, as a percentage, a deposit must be at least.
const INCOME_FROM_PERCENT: i128 = 90;

/// One date of a stored income that a deposit may be.
struct Expected<'a> {
    on: Date,
    /// The item's position in the input.
    index: usize,
    item: &'a ItemInput,
}

/// A deposit that may be an occurrence, by their positions. Ordered best first.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Pair {
    larger_than_planned: bool,
    days_apart: i64,
    early: bool,
    amount_apart: i128,
    expected: usize,
    deposit: usize,
}

/// Stored income, the only kind a deposit can be: a what-if's is imagined.
fn is_stored_income(item: &ItemInput) -> bool {
    item.direction == PlanDirection::Inflow && matches!(item.source, LineSource::PlannedItem { .. })
}

/// `as_of` and the days after it whose income may already have arrived, exclusive.
fn early_until(as_of: Date) -> Date {
    as_of
        .checked_add(Span::new().days(INCOME_EARLY_DAYS + 1))
        .unwrap_or(Date::MAX)
}

/// The occurrences dated `input.as_of` or in the days after it that already arrived, each with its
/// item's position in the input, by date.
pub(super) fn arrived(
    input: &ForecastInput,
) -> Result<Vec<(usize, OccurrencePayment)>, ForecastError> {
    let expected = expected(input);
    let deposits = standing_deposits(input);
    let mut pairs = pairs(&expected, &deposits);
    pairs.sort_unstable();

    let (mut taken, mut used) = (BTreeSet::new(), BTreeSet::new());
    let mut arrived = Vec::new();
    for pair in pairs {
        if taken.contains(&pair.expected) || used.contains(&pair.deposit) {
            continue;
        }
        taken.insert(pair.expected);
        used.insert(pair.deposit);
        // An earlier one only keeps its deposit from the next: it is in no total either way.
        if let (Some(one), Some(deposit)) =
            (expected.get(pair.expected), deposits.get(pair.deposit))
            && one.on >= input.as_of
        {
            arrived.push((one.index, listed(one, deposit)?));
        }
    }
    arrived.sort_by_key(|(index, payment)| (payment.on, *index));
    Ok(arrived)
}

fn listed(
    one: &Expected<'_>,
    deposit: &ReceivedTransaction,
) -> Result<OccurrencePayment, ForecastError> {
    let planned = one.item.amount;
    let received = i128::from(deposit.received_minor);
    Ok(OccurrencePayment {
        on: one.on,
        amount: planned,
        paid_by: Some(PaidBy {
            transaction: deposit.transaction,
            posted_on: deposit.posted_on,
            amount: money(received, planned.currency)?,
            difference: money(received - i128::from(planned.minor_units), planned.currency)?,
        }),
        before_history: false,
    })
}

/// The occurrences a deposit may be, by date and then input order, from the look-back on: last
/// week's pay takes part so that its deposit isn't taken for next week's. Income expected in an
/// account that doesn't count is in no total, and a deposit read here never landed there.
fn expected(input: &ForecastInput) -> Vec<Expected<'_>> {
    let counted: BTreeSet<AccountId> = input
        .accounts
        .iter()
        .filter(|account| not_counted(account).is_none())
        .map(|account| account.id)
        .collect();
    let (from, until) = (bills_looked_at_from(input.as_of), early_until(input.as_of));
    let mut expected: Vec<Expected<'_>> = input
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            is_stored_income(item) && item.account_hint.is_none_or(|hint| counted.contains(&hint))
        })
        .flat_map(|(index, item)| {
            item.occurrences(from, until)
                .into_iter()
                .map(move |on| Expected { on, index, item })
        })
        .collect();
    expected.sort_by_key(|one| (one.on, one.index));
    expected
}

/// The deposits up to `input.as_of` that may be a pay, by date. One taken back whole isn't: an
/// amount out of exactly its size, in its category and currency, cancels the newest such deposit on
/// or before its day. A possible duplicate isn't either, though it can be the one taken back.
fn standing_deposits(input: &ForecastInput) -> Vec<&ReceivedTransaction> {
    let mut rows: Vec<&ReceivedTransaction> = input
        .received_transactions
        .iter()
        .filter(|row| row.posted_on <= input.as_of)
        .collect();
    rows.sort_by_key(|row| (row.posted_on, row.transaction));
    let (mut deposits, taken_back): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|row| row.received_minor > 0);
    for back in taken_back {
        let cancelled = deposits.iter().rposition(|row| {
            row.posted_on <= back.posted_on
                && (row.category, row.currency) == (back.category, back.currency)
                && i128::from(row.received_minor) == -i128::from(back.received_minor)
        });
        if let Some(at) = cancelled {
            deposits.remove(at);
        }
    }
    deposits.retain(|row| !row.possible_duplicate);
    deposits
}

/// Every deposit with every occurrence it may be.
fn pairs(expected: &[Expected<'_>], deposits: &[&ReceivedTransaction]) -> Vec<Pair> {
    let mut pairs = Vec::new();
    for (deposit_at, deposit) in deposits.iter().enumerate() {
        let received = i128::from(deposit.received_minor);
        for (expected_at, one) in expected.iter().enumerate() {
            let item = one.item;
            if item.category != Some(deposit.category) || item.amount.currency != deposit.currency {
                continue;
            }
            // Positive when it came before its date.
            let Ok(days_early) = deposit
                .posted_on
                .until(one.on)
                .map(|span| i64::from(span.get_days()))
            else {
                continue;
            };
            let planned = i128::from(item.amount.minor_units);
            let mut held = std::iter::once(planned).chain(item.also_matches_on(one.on));
            if days_early.abs() > INCOME_EARLY_DAYS
                || !held
                    .clone()
                    .any(|amount| received * 100 >= amount * INCOME_FROM_PERCENT)
            {
                continue;
            }
            pairs.push(Pair {
                larger_than_planned: !held.any(|amount| close_enough(received, amount)),
                days_apart: days_early.abs(),
                early: days_early > 0,
                amount_apart: (received - planned).abs(),
                expected: expected_at,
                deposit: deposit_at,
            });
        }
    }
    pairs
}

/// A caution for each occurrence of `item`, stored income, in the days after `as_of` that
/// `adjustment` doesn't say arrived: it still counts, and nothing here can rule out that it came
/// some way no deposit was matched to.
pub(super) fn due_soon<'a>(
    item: &'a ItemInput,
    adjustment: &'a ItemAdjustment,
    as_of: Date,
) -> impl Iterator<Item = Caution> + 'a {
    let dates = if is_stored_income(item) {
        let tomorrow = as_of.tomorrow().unwrap_or(Date::MAX);
        item.occurrences(tomorrow, early_until(as_of))
    } else {
        Vec::new()
    };
    dates
        .into_iter()
        .filter(|on| adjustment.paid_ahead.binary_search(on).is_err())
        .map(|on| Caution::IncomeDueSoon {
            item: item.source,
            name: item.name.clone(),
            on,
            amount: item.amount,
        })
}
