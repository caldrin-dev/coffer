//! Stored planned items as the calculation reads them: which version of a recurring item each month
//! holds, and what was spent on a goal.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use coffer_domain::forecast::{
    BILL_EARLY_PAYMENT_DAYS, ItemInput, LineSource, bills_looked_at_from,
};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    CalendarMonth, GoalSpending, MonthSpan, PlanItemType, PlanSchedule, PlanValues, SettlementKind,
    settlement_applies,
};
use coffer_store::{GoalSpent, PlannedItemRecord};
use jiff::Span;
use jiff::civil::Date;

use crate::ledger::settlements::Settled;

/// What was spent on each goal, in every currency it was spent in.
pub(super) fn by_goal(spent: Vec<GoalSpent>) -> BTreeMap<PlannedItemId, Vec<GoalSpent>> {
    let mut found: BTreeMap<PlannedItemId, Vec<GoalSpent>> = BTreeMap::new();
    for one in spent {
        found.entry(one.goal).or_default().push(one);
    }
    found
}

/// The inputs of a stored item: one, but for a recurring item whose history reaches the
/// look-back, which is one per version in force from last month on, each counting only the
/// months it is in force for. A bill is matched to the amounts it held during a month as
/// well as its own, so lowering one already paid doesn't make it unpaid. A goal holds the values in
/// force in `as_of`'s month and counts what was spent in their currency. A one-off is read as
/// [`PlanSchedule::read_in`] says, asked in `today`'s month, or in `as_of`'s when that is later:
/// a forecast from an earlier day reads it as the report and a settlement do.
pub(super) fn stored_items(
    item: &PlannedItemRecord,
    as_of: Date,
    today: Date,
    goal_spent: &BTreeMap<PlannedItemId, Vec<GoalSpent>>,
    both_sides: &BTreeSet<(PlannedItemId, Currency)>,
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> Vec<ItemInput> {
    let (Ok(this_month), Ok(first), Ok(today_month)) = (
        CalendarMonth::of(as_of),
        CalendarMonth::of(bills_looked_at_from(as_of)),
        CalendarMonth::of(today),
    ) else {
        return Vec::new();
    };
    if item.schedule.item_type() == PlanItemType::Recurring {
        let looked_at = MonthSpan {
            from: Some(first),
            until: None,
        };
        let months = [first, first.next(), first.next().next()];
        return recurring_inputs(item, looked_at, &months, settled);
    }
    let month = item
        .schedule
        .read_in(this_month, this_month.max(today_month));
    let input = dated_once_input(item, month, settled);
    let currency = input.amount.currency;
    let linked = goal_spent.get(&item.id).into_iter().flatten();
    let spending = GoalSpending::sorted(currency, linked.clone().map(|one| one.spent));
    vec![ItemInput {
        goal_spent_minor: spending.counted_minor,
        goal_spent_by_start_minor: spending
            .spent_by_start(input.amount, linked.map(|one| one.by_start)),
        goal_other_currencies: spending.other_currencies,
        goal_linked_both_sides: both_sides.contains(&(item.id, currency)),
        ..input
    }]
}

/// `items` as a forecast from `as_of`, asked on `today`, reads them, without what goals spent.
pub(in crate::ledger) fn items_at<T: Borrow<PlannedItemRecord>>(
    items: &[T],
    as_of: Date,
    today: Date,
    settled: &Settled,
) -> Vec<ItemInput> {
    let not_settled = BTreeMap::new();
    items
        .iter()
        .map(Borrow::borrow)
        .flat_map(|item| {
            let settled = settled.get(&item.id).unwrap_or(&not_settled);
            stored_items(
                item,
                as_of,
                today,
                &BTreeMap::new(),
                &BTreeSet::new(),
                settled,
            )
        })
        .collect()
}

/// The recurring items and one-offs of `items` as the record of closed months reads them: every
/// version in force in a month of `days`, or of the week after, whose bills a payment made early
/// may be for. A one-off holds what a forecast from `today` reads it at.
pub(in crate::ledger) fn items_over<T: Borrow<PlannedItemRecord>>(
    items: &[T],
    (from, through): (Date, Date),
    today: Date,
    settled: &Settled,
) -> Vec<ItemInput> {
    let paid_until = through
        .checked_add(Span::new().days(BILL_EARLY_PAYMENT_DAYS))
        .unwrap_or(Date::MAX);
    let (Ok(first), Ok(last), Ok(this_month)) = (
        CalendarMonth::of(from),
        CalendarMonth::of(paid_until),
        CalendarMonth::of(today),
    ) else {
        return Vec::new();
    };
    let looked_at = MonthSpan {
        from: Some(first),
        until: Some(last.next()),
    };
    let months: Vec<CalendarMonth> = iter::successors(Some(first), |month| Some(month.next()))
        .take_while(|month| *month <= last)
        .collect();
    let not_settled = BTreeMap::new();
    items
        .iter()
        .map(Borrow::borrow)
        .flat_map(|item| {
            let settled = settled.get(&item.id).unwrap_or(&not_settled);
            match item.schedule {
                PlanSchedule::Recurring { .. } => {
                    recurring_inputs(item, looked_at, &months, settled)
                }
                PlanSchedule::OneOff { .. } => {
                    let month = item.schedule.read_in(this_month, this_month);
                    vec![dated_once_input(item, month, settled)]
                }
                PlanSchedule::Goal { .. } => Vec::new(),
            }
        })
        .collect()
}

/// One input per version of `item`, a recurring one, in force in `looked_at`, matched to the
/// amounts it held during each of `months` as well as its own.
fn recurring_inputs(
    item: &PlannedItemRecord,
    looked_at: MonthSpan,
    months: &[CalendarMonth],
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> Vec<ItemInput> {
    let versions = item.versions.timeline();
    let dated = item.schedules.timeline().iter().flat_map(|dated| {
        versions.iter().filter_map(move |one| {
            let span = one.span.shared_with(dated.span)?;
            Some((span, one.version.values, dated))
        })
    });
    dated
        .filter(|(span, ..)| span.overlaps(looked_at))
        .map(|(span, values, dated)| {
            let mut stored = ItemInput {
                schedule: dated.schedule,
                earlier: dated.span.from.and_then(|from| item.schedules.before(from)),
                rescheduled_in: dated.span.until,
                ..input_of(item, &values, span, settled)
            };
            for &month in months {
                match_amounts_held(item, &mut stored, month);
            }
            stored
        })
        .collect()
}

/// `item`, a one-off or a goal, at the values in force in `month`. A one-off is matched like a
/// bill: to the amounts it held during its own month too.
fn dated_once_input(
    item: &PlannedItemRecord,
    month: CalendarMonth,
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> ItemInput {
    let values = item.versions.in_force(month);
    let mut stored = input_of(item, values, MonthSpan::ALWAYS, settled);
    if let PlanSchedule::OneOff { on } = item.schedule
        && let Ok(its_month) = CalendarMonth::of(on)
    {
        match_amounts_held(item, &mut stored, its_month);
    }
    stored
}

/// `item` at `values`, with nothing spent on a goal.
fn input_of(
    item: &PlannedItemRecord,
    values: &PlanValues,
    in_force: MonthSpan,
    settled: &BTreeMap<CalendarMonth, SettlementKind>,
) -> ItemInput {
    ItemInput {
        source: LineSource::PlannedItem { id: item.id },
        name: item.name.as_str().to_owned(),
        category: Some(values.category),
        amount: values.amount,
        direction: values.direction,
        account_hint: item.account_hint,
        schedule: item.schedule,
        earlier: None,
        rescheduled_in: None,
        spending: values.spending,
        tier: values.tier,
        goal_spent_minor: 0,
        goal_spent_by_start_minor: 0,
        goal_other_currencies: Vec::new(),
        goal_linked_both_sides: false,
        // One stored on a month these values make a budget or income says nothing of it: taking
        // it at its word would lower a budget's need below what is unspent.
        settled: if settlement_applies(values.direction, &item.schedule, values.spending) {
            settled.clone()
        } else {
            BTreeMap::new()
        },
        in_force,
        also_matches: BTreeMap::new(),
    }
}

/// Lets a payment match `stored` by the amounts `item` held during `month`.
fn match_amounts_held(item: &PlannedItemRecord, stored: &mut ItemInput, month: CalendarMonth) {
    let held: Vec<Money> = item
        .versions
        .held_during(month)
        .into_iter()
        .map(|values| values.amount)
        .filter(|amount| amount.currency == stored.amount.currency)
        .collect();
    stored.also_matches.insert(month, held);
}
