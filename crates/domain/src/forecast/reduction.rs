//! What actual spending does to the plan (spec §6.8, §8.9 R9, R9b). Only stored outflows are
//! touched: a hypothetical item neither reduces, consumes nor owes, and a goal has spending of
//! its own.
//!
//! A recurring bill or a one-off counts in full until it is paid, or until its date passes unpaid.
//! What became of each is read from [`Bills`], which [`todays_bills`] builds: nothing here matches
//! a payment. A payment may come up to
//! [`BILL_EARLY_PAYMENT_DAYS`](super::BILL_EARLY_PAYMENT_DAYS) before the date (spec §10.8): from
//! the day it posts the occurrence needs nothing, whether it is dated `as_of` or within that week
//! after, since the money has already left the balance. One past its date, back through last month,
//! that nothing paid is still needed, and reported, since the money may have gone under another
//! category; one not yet due that nothing paid simply counts, and owes no caution.
//!
//! A budget is reduced, and it counts its whole calendar month: all its occurrences in
//! `as_of`'s month, before `as_of` too, go into its line and the first bucket, so what it
//! has not spent is still needed. Later months count only inside the window. Each
//! category and currency has one pool: the month's spending less what paid a bill, floored at
//! 0. The pool then pays for the month's budget occurrences, those of budgets repeating monthly or
//! more often first and the rest after, each in date order ([`spend_on_budgets`], the one place
//! that says so). So one purchase never reduces two items, and a paid bill never eats a budget.
//!
//! A settled occurrence (R9a) is out of all of this: it owes no gap and pays no transaction away
//! from another bill. One settled as paid does keep what it was paid with off a budget, but never
//! so far that settling raises the need before covers.
//!
//! Spending does nothing to stored income, but a deposit does (R9d): an occurrence that
//! [`income_arrived`] says has already arrived is in the balance, so it needs no counting.
//!
//! [Covers](super::covers) come last. They move what the plan sets aside and none of the above.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::bill_matching::{Bill, Matching};
use super::bills_paid::paid_by;
use super::buckets::is_long_budget;
use super::covers::{CoverMoves, Moves};
use super::months::MonthsRecord;
use super::todays_bills::{self, TodaysBills, budgets_of};
use super::types::{
    Caution, ForecastError, ForecastInput, ItemInput, LineSource, OccurrencePayment,
};
use super::{income_arrived, money};
use crate::bills::{self, BillState, Bills};
use crate::ids::CategoryId;
use crate::money::{Currency, Money};
use crate::plan::{CalendarMonth, PlanDirection, PlanSchedule, PlanSpending};

pub(super) type PoolKey = (CategoryId, Currency);

/// One occurrence of an item, by its position in the input.
pub(super) struct Occurrence {
    pub(super) on: Date,
    pub(super) index: usize,
    pub(super) key: PoolKey,
    pub(super) amount: i128,
    /// Of a budget that repeats less often than monthly, which only gets what is past the others.
    is_long: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ItemAdjustment {
    /// What [`Bills`] says of its dates, by date.
    pub(super) bills: Vec<bills::Bill>,
    /// The date of the last bill of its item, in whichever input that is. Of a bill or a one-off,
    /// a later date is to come, and an earlier one that isn't in `bills` is no bill.
    pub(super) last_bill_on: Option<Date>,
    /// What comes off a budget's occurrences this month.
    pub(super) reduced_by: i128,
    /// What spending took off a budget's need. With covers that isn't `reduced_by`: what it was
    /// given may be spent too, and what it gave was no longer there to spend.
    pub(super) lowered_by: i128,
    /// What a recurring bill or one-off dated before `as_of` still needs.
    pub(super) unpaid: i128,
    /// What the transactions say of each occurrence the look-back reaches, and of each later one
    /// a payment already paid, by date. For income, each from `as_of` on that already arrived.
    pub(super) payments: Vec<OccurrencePayment>,
    /// The occurrences dated `as_of` or later that a payment already paid, or that already
    /// arrived, in date order: they count nowhere.
    pub(super) paid_ahead: Vec<Date>,
    /// For income, the first date past the week ahead that a deposit no date took may be: it
    /// counts, and may have arrived.
    pub(super) came_early: Option<Date>,
    /// What covers add to what it still needs this month, never taking off more than that.
    pub(super) covered: i128,
    /// What covers gave it and took from it.
    pub(super) moves: Moves,
}

impl ItemAdjustment {
    /// What became of its date `on`, or `None` while there is nothing to say of it.
    pub(super) fn bill_on(&self, on: Date) -> Option<&bills::Bill> {
        let found = self.bills.binary_search_by_key(&on, |bill| bill.id.on);
        self.bills.get(found.ok()?)
    }

    /// Its bills dated before `as_of` that money is still held for, by date: what `unpaid` adds up.
    pub(super) fn late(&self, as_of: Date) -> impl Iterator<Item = &bills::Bill> {
        let held = self.bills.iter().filter(|bill| bill.is_held);
        held.filter(move |bill| bill.id.on < as_of)
    }

    /// Whether a person settled its date `on`.
    pub(super) fn is_settled(&self, on: Date) -> bool {
        self.bill_on(on)
            .is_some_and(|bill| bill.closed_by_word().is_some())
    }
}

#[derive(Default)]
pub(super) struct NotSeen {
    pub(super) amount: i128,
    pub(super) items: Vec<LineSource>,
}

pub(super) struct Reduction {
    /// One per item, in input order.
    pub(super) by_item: Vec<ItemAdjustment>,
    /// The gaps dated this month, per category and currency, and the items they belong to.
    pub(super) not_seen: BTreeMap<PoolKey, NotSeen>,
    /// What to say of a single occurrence: unpaid from last month, or unclear.
    pub(super) bill_cautions: Vec<Caution>,
    /// What to say of the covers that move less than they were made for.
    pub(super) cover_cautions: Vec<Caution>,
    /// The currencies with a bill from last month unpaid.
    pub(super) last_month_unpaid_currencies: BTreeSet<Currency>,
    /// The currencies where more spending found this month could change the number:
    /// a budget still to reduce, or a gap it might close.
    pub(super) spending_sensitive_currencies: BTreeSet<Currency>,
    /// The pools where a bill settled as paid decided how much of the spending is the budget's,
    /// because no transaction says what paid it.
    pub(super) assumed: BTreeSet<PoolKey>,
    /// What became of each bill, and what bills took off budgets.
    pub(super) answers: Bills,
    /// The occurrences that could take a payment, by date and then input order. Only the record of
    /// the months before reads them, which goes by the same matching.
    pub(super) bills: Vec<Bill>,
    /// What the transactions say of `bills`.
    pub(super) matching: Matching,
    /// What each category and currency spent this month.
    pub(super) spent: BTreeMap<PoolKey, i128>,
    /// What bills left of `spent` to the budgets. Below 0 there is nothing left.
    pub(super) left_to_budgets: BTreeMap<PoolKey, i128>,
}

/// A stored outflow's category, the only kind of item that shares a pool.
pub(super) fn pool_key(item: &ItemInput) -> Option<PoolKey> {
    let stored = matches!(item.source, LineSource::PlannedItem { .. });
    let outflow = item.direction == PlanDirection::Outflow;
    let category = item.category.filter(|_| stored && outflow)?;
    Some((category, item.amount.currency))
}

/// A stored budget, which counts its whole month. Only a recurring outflow is one, so a
/// one-off marked as a budget stays what it is.
pub(super) fn is_stored_budget(item: &ItemInput) -> bool {
    pool_key(item).is_some()
        && item.spending == Some(PlanSpending::Budget)
        && matches!(item.schedule, PlanSchedule::Recurring { .. })
}

/// Whether [`Bills`] holds the dates of `item`: a stored recurring bill or a one-off going out.
pub(super) fn is_bill(item: &ItemInput) -> bool {
    let is_goal = matches!(item.schedule, PlanSchedule::Goal { .. });
    pool_key(item).is_some() && !is_stored_budget(item) && !is_goal
}

/// The first day `item`'s occurrences count from. An inflow counts from the day after
/// `as_of`: a balance dated `as_of` may already hold that day's money, so counting it
/// could count it twice, and if it hasn't arrived the surplus reads low, the safe direction.
pub(super) fn counts_from(item: &ItemInput, as_of: Date) -> Date {
    if item.direction == PlanDirection::Inflow {
        as_of.tomorrow().unwrap_or(Date::MAX)
    } else if is_stored_budget(item) {
        as_of.first_of_month()
    } else {
        as_of
    }
}

/// The occurrences on `dates` of `item`, at `index`, whose spending is in the pool `key`.
pub(super) fn occurrences(
    dates: Vec<Date>,
    index: usize,
    item: &ItemInput,
    key: PoolKey,
) -> impl Iterator<Item = Occurrence> + use<> {
    let amount = i128::from(item.amount.minor_units);
    let is_long = is_long_budget(item);
    dates.into_iter().map(move |on| Occurrence {
        on,
        index,
        key,
        amount,
        is_long,
    })
}

/// What spending through the day `spent_through` does to the plan over a window up to
/// `end_exclusive`. `category_spent` holds the spending of `as_of`'s month through that day, so
/// a payment posted after it, which may still pay a bill, takes nothing from it.
pub(super) fn reduce(
    input: &ForecastInput,
    end_exclusive: Date,
    spent_through: Date,
) -> Result<Reduction, ForecastError> {
    reduce_with(input, end_exclusive, spent_through, None)
}

/// [`reduce`], or for a closed month, whose last day is `as_of`, what the record `closed` says of
/// its spending and of what paid its bills and those of the month before.
pub(super) fn reduce_with(
    input: &ForecastInput,
    end_exclusive: Date,
    spent_through: Date,
    closed: Option<&MonthsRecord>,
) -> Result<Reduction, ForecastError> {
    let in_month = CalendarMonth::of(input.as_of).map_err(|_| ForecastError::OutOfRange)?;
    let spent = closed.map_or_else(
        || {
            let mut spent: BTreeMap<PoolKey, i128> = BTreeMap::new();
            for row in &input.category_spent {
                *spent.entry((row.category, row.currency)).or_default() +=
                    i128::from(row.spent_minor);
            }
            spent
        },
        |record| record.spent_in(in_month),
    );
    let TodaysBills {
        answers,
        looked_at,
        matching,
        month_budgets,
        refund_cautions,
    } = todays_bills::read(input, end_exclusive, spent_through, &spent, closed)?;
    #[cfg(test)]
    let answers = super::tests::by_hand::instead_of(answers);

    let mut by_item = with_bills(input, &answers);
    let Outcome {
        not_seen,
        mut bill_cautions,
        last_month_unpaid_currencies,
        missing_history,
        mut spending_sensitive_currencies,
    } = record_bills(input, closed.is_some(), &mut by_item)?;
    record_income(input, &mut by_item)?;

    bill_cautions.extend(refund_cautions);
    for (currency, (occurrences, amount)) in missing_history {
        bill_cautions.push(Caution::BillHistoryMissing {
            starts_on: input.earliest_transaction,
            currency,
            occurrences,
            amount: money(amount, currency)?,
        });
    }
    spending_sensitive_currencies.extend(month_budgets.iter().map(|one| one.key.1));

    let taken = |key| answers.taken().of(budgets_of(in_month, key));
    let left_to_budgets: BTreeMap<PoolKey, i128> = spent
        .iter()
        .map(|(&key, &spent)| (key, spent - taken(key).in_the_forecast))
        .collect();
    let assumed = spent
        .keys()
        .copied()
        .filter(|&key| taken(key).is_assumed)
        .collect();
    let covers = CoverMoves::read_with_bills(input, in_month, &by_item)?;
    let mut past_budgets = left_to_budgets.clone();
    for (index, taken) in spend_on_budgets(month_budgets, &mut past_budgets) {
        if let Some(adjustment) = by_item.get_mut(index) {
            adjustment.reduced_by = taken;
            adjustment.lowered_by = taken;
        }
    }
    let cover_cautions = covers.enter(input, &past_budgets, &mut by_item)?;

    Ok(Reduction {
        by_item,
        not_seen,
        bill_cautions,
        cover_cautions,
        last_month_unpaid_currencies,
        spending_sensitive_currencies,
        assumed,
        answers,
        bills: looked_at,
        matching,
        spent,
        left_to_budgets,
    })
}

/// An adjustment for each item, in input order, with what `answers` says of its dates. An item given
/// as several inputs, each with values of its own, has each date in one of them.
fn with_bills(input: &ForecastInput, answers: &Bills) -> Vec<ItemAdjustment> {
    let of_item = |item: &ItemInput| {
        let LineSource::PlannedItem { id } = item.source else {
            return ItemAdjustment::default();
        };
        let mut found: Vec<bills::Bill> = answers.of(id).cloned().collect();
        let last_bill_on = found.last().map(|bill| bill.id.on);
        if let (Some(first), Some(last)) = (found.first(), last_bill_on) {
            let until = last.tomorrow().unwrap_or(Date::MAX);
            let its_own = item.occurrences(first.id.on, until);
            found.retain(|bill| its_own.binary_search(&bill.id.on).is_ok());
        }
        ItemAdjustment {
            bills: found,
            last_bill_on,
            ..ItemAdjustment::default()
        }
    };
    input.items.iter().map(of_item).collect()
}

/// What the occurrences add up to, across items.
#[derive(Default)]
struct Outcome {
    not_seen: BTreeMap<PoolKey, NotSeen>,
    bill_cautions: Vec<Caution>,
    last_month_unpaid_currencies: BTreeSet<Currency>,
    /// How many occurrences before the first transaction, and how much, per currency.
    missing_history: BTreeMap<Currency, (u32, i128)>,
    spending_sensitive_currencies: BTreeSet<Currency>,
}

/// Enters what the deposits say of stored income: what already arrived, and what may have.
fn record_income(
    input: &ForecastInput,
    by_item: &mut [ItemAdjustment],
) -> Result<(), ForecastError> {
    let arrivals = income_arrived::arrived(input)?;
    for (index, payment) in arrivals.payments {
        if let Some(adjustment) = by_item.get_mut(index) {
            adjustment.paid_ahead.push(payment.on);
            adjustment.payments.push(payment);
        }
    }
    for (index, on) in arrivals.in_doubt {
        if let Some(adjustment) = by_item.get_mut(index) {
            adjustment.came_early = Some(on);
        }
    }
    Ok(())
}

/// Enters what became of each bill nobody settled, by date and then input order. `closed` says that
/// `as_of` is the last day of a month that is over.
fn record_bills(
    input: &ForecastInput,
    closed: bool,
    by_item: &mut [ItemAdjustment],
) -> Result<Outcome, ForecastError> {
    let mut unsettled: Vec<(usize, bills::Bill)> = Vec::new();
    for (index, adjustment) in by_item.iter().enumerate() {
        let of_item = adjustment.bills.iter();
        let of_item = of_item.filter(|bill| bill.closed_by_word().is_none());
        unsettled.extend(of_item.map(|bill| (index, bill.clone())));
    }
    unsettled.sort_by_key(|&(index, ref bill)| (bill.id.on, index));
    let mut outcome = Outcome::default();
    for (index, bill) in &unsettled {
        if let (Some(item), Some(adjustment)) = (input.items.get(*index), by_item.get_mut(*index)) {
            record(input.as_of, closed, bill, item, adjustment, &mut outcome)?;
        }
    }
    Ok(outcome)
}

/// Enters one unsettled bill. One dated `as_of` or later owes nothing yet: paid, it is listed for
/// what paid it and needs nothing; if not, it counts in full, from the window, and only today's is
/// listed. Every day of a `closed` month has passed.
fn record(
    as_of: Date,
    closed: bool,
    bill: &bills::Bill,
    item: &ItemInput,
    adjustment: &mut ItemAdjustment,
    outcome: &mut Outcome,
) -> Result<(), ForecastError> {
    let (on, amount) = (bill.id.on, bill.amount);
    let currency = amount.currency;
    let paid = bill.state == BillState::Paid;
    if bill.state == BillState::ToCome {
        return Ok(());
    }
    let before_history = bill.by_todays_rules.before_history;
    adjustment.payments.push(OccurrencePayment {
        on,
        amount,
        paid_by: paid_by(bill)?,
        before_history,
    });
    if before_history {
        let (occurrences, total) = outcome.missing_history.entry(currency).or_default();
        *occurrences = occurrences.saturating_add(1);
        *total += i128::from(amount.minor_units);
        return Ok(());
    }
    let due = on < as_of || (closed && on == as_of);
    if paid && !due {
        adjustment.paid_ahead.push(on);
    }
    if paid || !due {
        return Ok(());
    }

    let held = i128::from(bill.held_minor);
    adjustment.unpaid += held;
    outcome.spending_sensitive_currencies.insert(currency);
    if on < as_of.first_of_month() {
        outcome.last_month_unpaid_currencies.insert(currency);
        outcome.bill_cautions.push(Caution::BillUnpaidLastMonth {
            item: item.source,
            on,
            amount: money(held, currency)?,
        });
    } else if let Some(category) = bill.category {
        let gap = outcome.not_seen.entry((category, currency)).or_default();
        gap.amount += held;
        if !gap.items.contains(&item.source) {
            gap.items.push(item.source);
        }
    }
    if let Some(unclear) = bill.by_todays_rules.unclear {
        outcome.bill_cautions.push(Caution::BillPaymentUnclear {
            item: item.source,
            on,
            amount,
            transaction: unclear.transaction,
            transaction_amount: Money {
                minor_units: unclear.amount_minor,
                currency,
            },
        });
    }
    Ok(())
}

/// Spends each pool on its budgets and says what each item took: those repeating monthly or more
/// often first (money redesign §10.10), the earliest first and in input order on the same day. A
/// pool below 0 is empty. `pools` keeps what is past its budgets. The order decides whose the
/// spending is, and never how much of it the budgets take together.
pub(super) fn spend_on_budgets(
    mut budgets: Vec<Occurrence>,
    pools: &mut BTreeMap<PoolKey, i128>,
) -> BTreeMap<usize, i128> {
    budgets.sort_by_key(|budget| (budget.is_long, budget.on));
    let mut taken_by: BTreeMap<usize, i128> = BTreeMap::new();
    for budget in budgets {
        if let Some(pool) = pools.get_mut(&budget.key) {
            let taken = budget.amount.min((*pool).max(0));
            *pool -= taken;
            *taken_by.entry(budget.index).or_default() += taken;
        }
    }
    taken_by
}
