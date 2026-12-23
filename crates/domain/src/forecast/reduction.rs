//! What actual spending does to the plan (spec §6.8, §8.9 R9, R9b). Only stored outflows are
//! touched: a hypothetical item neither reduces, consumes nor owes, and a goal has spending of
//! its own.
//!
//! A recurring bill or a one-off counts in full until it is paid, by a transaction
//! [`bill_matching`](super::bill_matching) matches to it, or until its date passes unpaid. A
//! payment may come up to [`BILL_EARLY_PAYMENT_DAYS`] before the date (spec §10.8): from the day
//! it posts the occurrence needs nothing, whether it is dated `as_of` or within that week after,
//! since the money has already left the balance. One past its date, back through last month, that
//! nothing paid is still needed, and reported, since the money may have gone under another
//! category; one not yet due that nothing paid simply counts, and owes no caution.
//!
//! A budget is reduced, and it counts its whole calendar month: all its occurrences in
//! `as_of`'s month, before `as_of` too, go into its line and the first bucket, so what it
//! has not spent is still needed. Later months count only inside the window. Each
//! category and currency has one pool: the month's spending less what paid a bill, floored at
//! 0. The pool then pays for the month's budget occurrences in date order, so one purchase never
//! reduces two items, and a paid bill never eats a budget.
//!
//! A settled occurrence (R9a) is out of all of this: it owes no gap and pays no transaction away
//! from another bill. One settled as paid does keep what it was paid with off a budget, but never
//! so far that settling raises the need.
//!
//! Spending does nothing to stored income, but a deposit does (R9d): an occurrence that
//! [`income_arrived`] says has already arrived is in the balance, so it needs no counting.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use jiff::Span;
use jiff::civil::Date;

use super::bill_matching::{
    BILL_EARLY_PAYMENT_DAYS, Bill, Matching, Seen, bills_looked_at_from, match_bills,
};
use super::months::MonthsRecord;
use super::settled::settlement_of;
use super::types::{
    Caution, ForecastError, ForecastInput, ItemInput, LineSource, OccurrencePayment, PaidBy,
    SpentTransaction,
};
use super::{income_arrived, money};
use crate::ids::CategoryId;
use crate::money::Currency;
use crate::plan::{CalendarMonth, PlanDirection, PlanSchedule, PlanSpending, SettlementKind};

pub(super) type PoolKey = (CategoryId, Currency);

/// One occurrence of an item, by its position in the input.
pub(super) struct Occurrence {
    pub(super) on: Date,
    pub(super) index: usize,
    pub(super) key: PoolKey,
    pub(super) amount: i128,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ItemAdjustment {
    /// What comes off a budget's occurrences this month.
    pub(super) reduced_by: i128,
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
    /// The currencies with a bill from last month unpaid.
    pub(super) last_month_unpaid_currencies: BTreeSet<Currency>,
    /// The currencies where more spending found this month could change the number:
    /// a budget still to reduce, or a gap it might close.
    pub(super) spending_sensitive_currencies: BTreeSet<Currency>,
    /// The pools where a bill settled as paid decided how much of the spending is the budget's,
    /// because no transaction says what paid it.
    pub(super) assumed: BTreeSet<PoolKey>,
    /// The occurrences that could take a payment, by date and then input order.
    pub(super) bills: Vec<Bill>,
    /// What the transactions say of `bills`.
    pub(super) matching: Matching,
    /// What each category and currency spent this month.
    pub(super) spent: BTreeMap<PoolKey, i128>,
    /// `spent` less what `matching` says transactions paid, before any charge for a bill settled
    /// as paid.
    pub(super) unclaimed: BTreeMap<PoolKey, i128>,
    /// What `bills` left of `spent` to the budgets. Below 0 there is nothing left.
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

pub(super) fn occurrences(
    dates: Vec<Date>,
    index: usize,
    key: PoolKey,
    amount: i128,
) -> impl Iterator<Item = Occurrence> {
    dates.into_iter().map(move |on| Occurrence {
        on,
        index,
        key,
        amount,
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
    let month_start = input.as_of.first_of_month();
    let in_month = CalendarMonth::of(month_start).map_err(|_| ForecastError::OutOfRange)?;
    let reducible_until = month_start
        .checked_add(Span::new().months(1))
        .map_or(end_exclusive, |next_month| next_month.min(end_exclusive));

    let rows = closed.map_or(&input.spent_transactions, |record| &record.rows);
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

    let (bills, month_budgets) = bills_and_budgets(input, reducible_until, end_exclusive);
    let matching = closed.map_or_else(
        || match_bills(&bills, input),
        |record| record.matching(&bills, &input.items, input.as_of),
    );
    let mut by_item = vec![ItemAdjustment::default(); input.items.len()];
    let mut outcome = Outcome::default();
    let read = Read {
        as_of: input.as_of,
        closed: closed.is_some(),
        rows,
    };
    for (bill, seen) in bills.iter().zip(&matching.seen) {
        if bill.settled.is_none()
            && let (Some(item), Some(adjustment)) =
                (input.items.get(bill.index), by_item.get_mut(bill.index))
        {
            record(&read, bill, *seen, item, adjustment, &mut outcome)?;
        }
    }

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

    let month = MonthSpent {
        spent: &spent,
        days: month_start..=spent_through,
        input,
    };
    let unclaimed = month.after_payments(&matching);
    let (left_to_budgets, assumed) = closed.map_or_else(
        || pools_settled(&month, &bills, &matching, &month_budgets),
        |record| record.left_in(in_month),
    );

    let Outcome {
        not_seen,
        mut bill_cautions,
        last_month_unpaid_currencies,
        missing_history,
        mut spending_sensitive_currencies,
    } = outcome;
    bill_cautions.extend(refund_cautions(rows, &bills, &matching)?);
    for (currency, (occurrences, amount)) in missing_history {
        bill_cautions.push(Caution::BillHistoryMissing {
            starts_on: input.earliest_transaction,
            currency,
            occurrences,
            amount: money(amount, currency)?,
        });
    }
    spending_sensitive_currencies.extend(month_budgets.iter().map(|one| one.key.1));
    for (index, taken) in spend_on_budgets(month_budgets, &mut left_to_budgets.clone()) {
        if let Some(adjustment) = by_item.get_mut(index) {
            adjustment.reduced_by = taken;
        }
    }

    Ok(Reduction {
        by_item,
        not_seen,
        bill_cautions,
        last_month_unpaid_currencies,
        spending_sensitive_currencies,
        assumed,
        bills,
        matching,
        spent,
        unclaimed,
        left_to_budgets,
    })
}

/// The occurrences that could take a payment, by date and then input order, and those of the
/// budgets from the start of `input.as_of`'s month up to `reducible_until`.
fn bills_and_budgets(
    input: &ForecastInput,
    reducible_until: Date,
    end_exclusive: Date,
) -> (Vec<Bill>, Vec<Occurrence>) {
    let month_start = input.as_of.first_of_month();
    let looked_at_from = bills_looked_at_from(input.as_of);
    let through_as_of = input.as_of.tomorrow().unwrap_or(Date::MAX);
    // The last day a payment already made may be for, exclusive. It may cross into next month.
    let early_until = input
        .as_of
        .checked_add(Span::new().days(BILL_EARLY_PAYMENT_DAYS + 1))
        .map_or(end_exclusive, |day| day.min(end_exclusive));
    let mut bills = Vec::new();
    let mut month_budgets = Vec::new();
    for (index, item) in input.items.iter().enumerate() {
        let Some(key) = pool_key(item) else {
            continue;
        };
        let amount = i128::from(item.amount.minor_units);
        if is_stored_budget(item) {
            let dates = item.occurrences(month_start, reducible_until);
            month_budgets.extend(occurrences(dates, index, key, amount));
        } else {
            // A goal has no occurrences, so this is recurring bills and one-offs. One dated
            // `as_of`, or within the week after, may be what a payment already made paid, so it
            // can take a transaction, but it has not passed, so it owes no gap. One settled as
            // paid later this month, or in that week, was paid, so it has a claim on what was
            // spent too.
            let bill = |on| Bill {
                on,
                index,
                key,
                amount,
                settled: settlement_of(item, on),
                // Last month's only: this month's is what a balance-only household still has to
                // answer for, with a caution and a way to settle it.
                before_history: on < month_start
                    && input.earliest_transaction.is_none_or(|first| on < first),
            };
            let dates = item.occurrences(looked_at_from, through_as_of);
            bills.extend(dates.into_iter().map(bill));
            // A settled one in the early window counts even in next month: a payment already
            // made may be how it was paid.
            let later = item.occurrences(through_as_of, reducible_until.max(early_until));
            bills.extend(later.into_iter().map(bill).filter(|one| match one.settled {
                Some(SettlementKind::Paid) => true,
                Some(SettlementKind::Skipped) => false,
                None => one.on < early_until,
            }));
        }
    }
    bills.sort_by_key(|bill| (bill.on, bill.index));
    (bills, month_budgets)
}

/// The month's spending per category and currency, and the days it was posted on.
struct MonthSpent<'a> {
    spent: &'a BTreeMap<PoolKey, i128>,
    days: RangeInclusive<Date>,
    input: &'a ForecastInput,
}

impl MonthSpent<'_> {
    /// What each pool holds once `matching` has taken the transactions that paid a bill.
    fn after_payments(&self, matching: &Matching) -> BTreeMap<PoolKey, i128> {
        let mut pools = self.spent.clone();
        for (&at, &amount) in &matching.taken {
            if let Some(row) = self
                .input
                .spent_transactions
                .get(at)
                .filter(|row| self.days.contains(&row.posted_on))
                && let Some(pool) = pools.get_mut(&(row.category, row.currency))
            {
                *pool -= amount;
            }
        }
        pools
    }

    /// The same, less what the bills settled as paid are charged.
    fn after(&self, bills: &[Bill], matching: &Matching) -> BTreeMap<PoolKey, i128> {
        let mut pools = self.after_payments(matching);
        for (&position, &charged) in &matching.settled_charges {
            if let Some(pool) = bills
                .get(position)
                .and_then(|bill| pools.get_mut(&bill.key))
            {
                *pool -= charged;
            }
        }
        pools
    }
}

/// What `seen` leaves `bills` counting, per category and currency: an occurrence counts in full
/// unless it was paid, whatever its date. Nothing that is settled or dated before the history
/// counts.
fn bills_counted(bills: &[Bill], seen: &[Seen]) -> BTreeMap<PoolKey, i128> {
    let mut counted: BTreeMap<PoolKey, i128> = BTreeMap::new();
    for (bill, seen) in bills.iter().zip(seen) {
        let counts =
            bill.settled.is_none() && !bill.before_history && !matches!(seen, Seen::Paid(..));
        if counts {
            *counted.entry(bill.key).or_default() += bill.amount;
        }
    }
    counted
}

/// The pools `matching` leaves, none lower than what its budgets would use with nothing settled,
/// less what settling saved in its category. A budget's need rises by no more than that use falls,
/// so settling can't raise the need, however a settled bill sends a payment on: to one not yet due,
/// which then needs nothing, or to a smaller one in tolerance.
///
/// Also the pools where that assumption moved the pool: a charge no transaction fits, or the
/// floor, so a budget's reduction there may be money that was the bill's.
fn pools_settled(
    month: &MonthSpent<'_>,
    bills: &[Bill],
    matching: &Matching,
    month_budgets: &[Occurrence],
) -> (BTreeMap<PoolKey, i128>, BTreeSet<PoolKey>) {
    let mut pools = month.after(bills, matching);
    if bills.iter().all(|bill| bill.settled.is_none()) {
        return (pools, BTreeSet::new());
    }
    let mut assumed: BTreeSet<PoolKey> = matching
        .settled_charges
        .iter()
        .filter(|&(_, &charged)| charged > 0)
        .filter_map(|(&position, _)| Some(bills.get(position)?.key))
        .collect();
    let plain: Vec<Bill> = bills
        .iter()
        .map(|bill| Bill {
            settled: None,
            ..*bill
        })
        .collect();
    let unsettled = match_bills(&plain, month.input);
    let pools_unsettled = month.after(&plain, &unsettled);
    let counted_unsettled = bills_counted(&plain, &unsettled.seen);
    let counted = bills_counted(bills, &matching.seen);
    let mut planned: BTreeMap<PoolKey, i128> = BTreeMap::new();
    for budget in month_budgets {
        *planned.entry(budget.key).or_default() += budget.amount;
    }
    for (key, pool) in &mut pools {
        let before = pools_unsettled
            .get(key)
            .copied()
            .unwrap_or_default()
            .min(planned.get(key).copied().unwrap_or_default());
        let saved = counted_unsettled.get(key).copied().unwrap_or_default()
            - counted.get(key).copied().unwrap_or_default();
        let floored = (*pool).max(before - saved);
        if floored > *pool {
            assumed.insert(*key);
        }
        *pool = floored;
    }
    (pools, assumed)
}

/// What to say of refunds that undid no charge, beside a bill paid in their category.
fn refund_cautions(
    rows: &[SpentTransaction],
    bills: &[Bill],
    matching: &Matching,
) -> Result<Vec<Caution>, ForecastError> {
    let paid_keys: BTreeSet<PoolKey> = bills
        .iter()
        .zip(&matching.seen)
        .filter(|(_, seen)| matches!(seen, Seen::Paid(..)))
        .map(|(bill, _)| bill.key)
        .collect();
    matching
        .uncounted_refunds
        .iter()
        .filter_map(|&at| rows.get(at))
        .filter(|row| paid_keys.contains(&(row.category, row.currency)))
        .map(|row| {
            Ok(Caution::RefundBesidePaidBill {
                category: row.category,
                transaction: row.transaction,
                amount: money(-i128::from(row.spent_minor), row.currency)?,
            })
        })
        .collect()
}

/// What the bills are read at.
struct Read<'a> {
    as_of: Date,
    /// Whether `as_of` is the last day of a month that is over.
    closed: bool,
    /// The transactions a [`Seen`] holds positions in.
    rows: &'a [SpentTransaction],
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

/// Enters what the transactions say of one unsettled occurrence. One dated `as_of` or later owes
/// nothing yet: paid, it is listed for what paid it and needs nothing; if not, it counts in full,
/// from the window, and only today's is listed. Every day of a closed month has passed.
fn record(
    read: &Read<'_>,
    bill: &Bill,
    seen: Seen,
    item: &ItemInput,
    adjustment: &mut ItemAdjustment,
    outcome: &mut Outcome,
) -> Result<(), ForecastError> {
    let as_of = read.as_of;
    let currency = bill.key.1;
    let paid = matches!(seen, Seen::Paid(..));
    if bill.on > as_of && !paid {
        return Ok(());
    }
    let row_at = |at: usize| read.rows.get(at);
    let paid_by = if let Seen::Paid(at, spent) = seen {
        row_at(at).map(|row| {
            Ok(PaidBy {
                transaction: row.transaction,
                posted_on: row.posted_on,
                amount: money(spent, currency)?,
                difference: money(spent - bill.amount, currency)?,
            })
        })
    } else {
        None
    }
    .transpose()?;
    let amount = money(bill.amount, currency)?;
    adjustment.payments.push(OccurrencePayment {
        on: bill.on,
        amount,
        paid_by,
        before_history: bill.before_history,
    });
    if bill.before_history {
        let (occurrences, total) = outcome.missing_history.entry(currency).or_default();
        *occurrences = occurrences.saturating_add(1);
        *total += bill.amount;
        return Ok(());
    }
    let due = bill.on < as_of || (read.closed && bill.on == as_of);
    if paid && !due {
        adjustment.paid_ahead.push(bill.on);
    }
    if paid || !due {
        return Ok(());
    }

    adjustment.unpaid += bill.amount;
    outcome.spending_sensitive_currencies.insert(currency);
    if bill.on < as_of.first_of_month() {
        outcome.last_month_unpaid_currencies.insert(currency);
        outcome.bill_cautions.push(Caution::BillUnpaidLastMonth {
            item: item.source,
            on: bill.on,
            amount,
        });
    } else {
        let gap = outcome.not_seen.entry(bill.key).or_default();
        gap.amount += bill.amount;
        if !gap.items.contains(&item.source) {
            gap.items.push(item.source);
        }
    }
    if let Seen::Unclear(at, spent) = seen
        && let Some(row) = row_at(at)
    {
        outcome.bill_cautions.push(Caution::BillPaymentUnclear {
            item: item.source,
            on: bill.on,
            amount,
            transaction: row.transaction,
            transaction_amount: money(spent, currency)?,
        });
    }
    Ok(())
}

/// Spends each pool on its budgets, earliest first and in input order on the same day, and says
/// what each item took. A pool below 0 is empty. `pools` keeps what is past its budgets.
pub(super) fn spend_on_budgets(
    mut budgets: Vec<Occurrence>,
    pools: &mut BTreeMap<PoolKey, i128>,
) -> BTreeMap<usize, i128> {
    budgets.sort_by_key(|budget| budget.on);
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
