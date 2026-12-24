//! Random covers (money redesign §4.6, §10.2): a plan that changed since they were made, sources
//! that no longer lend, chains and earlier months. The other properties run with them too.

use std::collections::BTreeMap;

use jiff::ToSpan;
use jiff::civil::Date;
use proptest::prelude::{Strategy, prop_assert, prop_assert_eq};
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use proptest::{collection, proptest};

use super::super::with_cover_months;
use super::{MAX_AMOUNT, input, wide};
use crate::forecast::covers::Moves;
use crate::forecast::reduction::{PoolKey, is_stored_budget, pool_key, reduce};
use crate::forecast::{
    CoverInput, ForecastInput, ItemInput, LineSource, compute_cash_projection, compute_forecast,
    compute_free_money, long_budgets,
};
use crate::ids::{CoverId, PlannedItemId};
use crate::money::{Currency, Money};
use crate::plan::{
    CalendarMonth, CoverSource, PlanDirection, PlanSchedule, PlanTier, SettlementKind, may_lend,
};

/// Which item gives, which gets, how much, how long ago and on which day.
pub(in crate::forecast::tests) type CoverPick = (usize, usize, i64, i32, i32);

pub(in crate::forecast::tests) fn cover_picks() -> impl Strategy<Value = Vec<CoverPick>> {
    collection::vec(
        (0..28_usize, 0..26_usize, 0..MAX_AMOUNT, 0..10, 0..31),
        0..14,
    )
}

/// Every two of `items` that a cover of `month` may name as source and target, by position: stored
/// outflows with a bucket in it and in one currency, whose tiers allow it.
fn lending(items: &[ItemInput], month: CalendarMonth) -> Vec<(usize, usize)> {
    let is_goal = |item: &ItemInput| matches!(item.schedule, PlanSchedule::Goal { .. });
    let long = long_budgets(items, month).unwrap();
    let is_long = |item: &ItemInput| {
        long.iter()
            .any(|one| item.source == LineSource::PlannedItem { id: one.item })
    };
    let planned: Vec<(usize, &ItemInput)> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.direction == PlanDirection::Outflow
                && matches!(item.source, LineSource::PlannedItem { .. })
                && (is_goal(item) || is_long(item) || !item.occurrences_in(month).is_empty())
        })
        .collect();
    let tier = |item: &ItemInput| match item.tier {
        _ if is_goal(item) => PlanTier::SavingToward,
        tier => tier.unwrap_or(PlanTier::MustPay),
    };
    let mut pairs = Vec::new();
    for &(from, source) in &planned {
        for &(to, target) in &planned {
            let lends = from != to
                && !is_goal(target)
                && source.amount.currency == target.amount.currency
                && may_lend(tier(source), tier(target));
            pairs.extend(lends.then_some((from, to)));
        }
    }
    pairs
}

/// Which of `items` a pick names as source and target: mostly two that may lend, so that many
/// covers move money, and otherwise any two, now and then one that is gone.
fn sides(from: usize, to: usize, items: &[ItemInput], pairs: &[(usize, usize)]) -> (usize, usize) {
    let any = |pick: usize| {
        if pick < 24 && !items.is_empty() {
            pick % items.len()
        } else {
            items.len()
        }
    };
    let is_bucket = |&&(source, _): &&(usize, usize)| {
        !matches!(items[source].schedule, PlanSchedule::Goal { .. })
    };
    let buckets: Vec<_> = pairs.iter().filter(is_bucket).copied().collect();
    if from < 14 && !buckets.is_empty() {
        buckets[(from * 26 + to) % buckets.len()]
    } else if from < 20 && !pairs.is_empty() {
        pairs[(from * 26 + to) % pairs.len()]
    } else {
        (any(from), any(to))
    }
}

/// Between items, but for a few from the emergency fund or with an item that is gone. Most are of
/// `as_of`'s month, and the rest of the two before it. An amount is up to a fifth more than the
/// source plans.
pub(in crate::forecast::tests) fn covers_of(
    picks: &[CoverPick],
    items: &[ItemInput],
    as_of: Date,
) -> Vec<CoverInput> {
    let id_of = |pick: usize| match items.get(pick).map(|item| item.source) {
        Some(LineSource::PlannedItem { id }) => id,
        _ => PlannedItemId::new(),
    };
    let pairs = lending(items, CalendarMonth::of(as_of).unwrap());
    picks
        .iter()
        .map(|&(from, to, minor, ago, day)| {
            let fund = from >= 26;
            let (from, to) = sides(from, to, items, &pairs);
            (fund, from, to, minor, ago, day)
        })
        .filter(|&(fund, from, to, ..)| fund || from != to)
        .map(|(fund, from, to, minor, ago, day)| {
            let first = as_of
                .first_of_month()
                .checked_sub((ago - 7).max(0).months())
                .unwrap();
            let days = if ago > 7 { 28 } else { i32::from(as_of.day()) };
            let planned = items
                .get(from)
                .or(items.get(to))
                .map_or(super::usd(MAX_AMOUNT), |item| item.amount);
            CoverInput {
                id: CoverId::new(),
                month: CalendarMonth::of(first).unwrap(),
                on: first.checked_add((day % days).days()).unwrap(),
                from: if fund {
                    CoverSource::EmergencyFund
                } else {
                    CoverSource::Bucket(id_of(from))
                },
                to: id_of(to),
                amount: Money {
                    minor_units: minor % (planned.minor_units + planned.minor_units / 5 + 1) + 1,
                    ..planned
                },
            }
        })
        .collect()
}

fn with(input: &ForecastInput, covers: Vec<CoverInput>) -> ForecastInput {
    with_cover_months(ForecastInput {
        today: input.as_of,
        covers,
        ..input.clone()
    })
}

fn moves(input: &ForecastInput) -> Vec<Moves> {
    let until = input.as_of.checked_add(1.month()).unwrap();
    let reduction = reduce(input, until, input.as_of).unwrap();
    let by_item = reduction.by_item.into_iter();
    by_item.map(|adjustment| adjustment.moves).collect()
}

/// The same household with no bill marked paid. What was skipped stays.
fn without_marked_paid(input: &ForecastInput) -> ForecastInput {
    let mut clear = input.clone();
    for item in &mut clear.items {
        item.settled.retain(|_, kind| *kind != SettlementKind::Paid);
    }
    clear
}

/// How many dates of `as_of`'s month a payment paid, of each item.
fn dates_paid(input: &ForecastInput) -> Vec<usize> {
    let month = CalendarMonth::of(input.as_of).unwrap();
    let until = input.as_of.checked_add(1.month()).unwrap();
    let by_item = reduce(input, until, input.as_of).unwrap().by_item;
    let paid = by_item.iter().map(|adjustment| {
        let dates = adjustment.payments.iter();
        dates
            .filter(|date| date.paid_by.is_some() && CalendarMonth::of(date.on) == Ok(month))
            .count()
    });
    paid.collect()
}

/// The most settling may raise the need by in each currency: what covers took from the bills
/// settled in `as_of`'s month, and what they gave the budgets sharing a category with one or with
/// a bill settled as paid last month, which may take this month's spending too (spec §8.9 R9a).
/// One skipped last month, or dated before the history, takes nothing, so it allows nothing.
///
/// And what covers took from an unsettled bill that a payment pays only because others are marked
/// paid, one of them in its category this month or last, with a budget there that may need more.
pub(in crate::forecast::tests) fn settling_allowance(
    input: &ForecastInput,
) -> BTreeMap<Currency, i128> {
    let month = CalendarMonth::of(input.as_of).unwrap();
    let last_month = CalendarMonth::of(month.first_day().yesterday().unwrap()).unwrap();
    let is_settled = |item: &ItemInput| item.settled.contains_key(&month);
    let owed_last_month = |item: &ItemInput| {
        let dates = item.occurrences_in(last_month);
        let first = input.earliest_transaction;
        dates
            .iter()
            .any(|&on| first.is_some_and(|first| on >= first))
    };
    let is_paid_last_month = |item: &ItemInput| {
        item.settled.get(&last_month) == Some(&SettlementKind::Paid) && owed_last_month(item)
    };
    let settled: Vec<_> = input
        .items
        .iter()
        .filter(|item| is_settled(item) || is_paid_last_month(item))
        .filter_map(pool_key)
        .collect();
    let is_marked_paid = |item: &ItemInput| {
        item.settled.get(&month) == Some(&SettlementKind::Paid) || is_paid_last_month(item)
    };
    let keys_of = |holds: &dyn Fn(&ItemInput) -> bool| -> Vec<_> {
        let items = input.items.iter().filter(|item| holds(item));
        items.filter_map(pool_key).collect()
    };
    let marked_paid = keys_of(&is_marked_paid);
    let with_budget = keys_of(&is_stored_budget);
    let paid_now = dates_paid(input);
    let paid_before = dates_paid(&without_marked_paid(input));
    let mut allowed = BTreeMap::new();
    for (at, (item, moves)) in input.items.iter().zip(moves(input)).enumerate() {
        let shares_with = |keys: &[PoolKey]| pool_key(item).is_some_and(|key| keys.contains(&key));
        let allowance = if is_settled(item) {
            moves.out_of
        } else if is_stored_budget(item) && shares_with(&settled) {
            moves.into
        } else if paid_now[at] > paid_before[at]
            && shares_with(&marked_paid)
            && shares_with(&with_budget)
        {
            moves.out_of
        } else {
            continue;
        };
        *allowed.entry(item.amount.currency).or_default() += allowance;
    }
    allowed
}

/// What free money holds back in each currency: what the plan still needs, and what goals have.
pub(in crate::forecast::tests) fn held(input: &ForecastInput) -> BTreeMap<Currency, (i128, i128)> {
    let answer = compute_free_money(input).unwrap();
    let rows = answer.currencies.into_iter();
    rows.map(|row| {
        let held = (wide(row.still_need.total), wide(row.set_aside));
        (row.currency, held)
    })
    .collect()
}

proptest! {
    /// Free money gets back at most what the sources gave: what buckets gave comes off what the
    /// plan needs, and what goals gave, less what they caught up, off what they have set aside.
    #[test]
    fn covers_free_no_more_than_sources_give(input in input()) {
        let covered = with(&input, input.covers.clone());
        let after = held(&covered);
        let moves = moves(&covered);
        for (currency, (need, set_aside)) in held(&with(&input, Vec::new())) {
            // A currency held in no account has no row once a goal in it needs nothing.
            let (need_after, set_aside_after) = after.get(&currency).copied().unwrap_or_default();
            let of_currency = || {
                let pairs = covered.items.iter().zip(&moves);
                pairs.filter(|(item, _)| item.amount.currency == currency)
            };
            let given: i128 = of_currency().map(|(_, moves)| moves.out_of).sum();
            let drawn: i128 = of_currency().map(|(_, moves)| moves.drawn()).sum();
            prop_assert!(need - need_after <= given, "the need fell by more than was given");
            let missing = set_aside - set_aside_after;
            prop_assert!((0..=drawn).contains(&missing), "goals miss more than was drawn");
        }
    }

    /// What buckets plan is moved, never made: only what goals gave is added, and no bucket plans
    /// less than nothing.
    #[test]
    fn covers_move_what_is_planned(input in input()) {
        let month = CalendarMonth::of(input.as_of).unwrap();
        let mut covers = input.covers.clone();
        covers.retain(|cover| cover.month == month);
        let covered = with(&input, covers);
        let moves = moves(&covered);
        let into: i128 = moves.iter().map(|moves| moves.into).sum();
        let out_of: i128 = moves.iter().map(|moves| moves.out_of).sum();
        let drawn: i128 = moves.iter().map(Moves::drawn).sum();
        prop_assert!((0..=drawn).contains(&(into - out_of)), "planned money was made or lost");

        let long = long_budgets(&covered.items, month).unwrap();
        for (item, moves) in covered.items.iter().zip(&moves) {
            if matches!(item.schedule, PlanSchedule::Goal { .. }) {
                prop_assert_eq!(moves.into + moves.out_of, 0, "a goal plans no month");
                continue;
            }
            let is_long = long
                .iter()
                .any(|one| item.source == LineSource::PlannedItem { id: one.item });
            let times = if is_long { 1 } else { item.occurrences_in(month).len() };
            let planned = wide(item.amount) * i128::try_from(times).unwrap();
            prop_assert!(planned + moves.into >= moves.out_of, "planned less than nothing");
        }
    }

    #[test]
    fn emergency_fund_covers_change_no_number(input in input()) {
        let plain = with(&input, Vec::new());
        let mut covers = input.covers.clone();
        for cover in &mut covers {
            cover.from = CoverSource::EmergencyFund;
        }
        let covered = with(&input, covers);
        prop_assert_eq!(compute_forecast(&covered), compute_forecast(&plain));
        prop_assert_eq!(compute_free_money(&covered), compute_free_money(&plain));
        prop_assert_eq!(compute_cash_projection(&covered), compute_cash_projection(&plain));
    }
}

/// The covers these properties are for do happen.
#[test]
fn random_covers_cover_the_cases() {
    let mut runner = TestRunner::deterministic();
    let strategy = input();
    let mut counts = BTreeMap::from([("moved", 0), ("absorbed", 0), ("drawn", 0), ("short", 0)]);
    let mut count = |name, happened| *counts.entry(name).or_insert(0) += usize::from(happened);
    for _ in 0..512 {
        let input = strategy.new_tree(&mut runner).unwrap().current();
        let covered = with(&input, input.covers.clone());
        let until = input.as_of.checked_add(1.month()).unwrap();
        let reduction = reduce(&covered, until, input.as_of).unwrap();
        for adjustment in &reduction.by_item {
            count("moved", adjustment.covered < 0);
            let absorbed = adjustment.moves.into > adjustment.covered.max(0);
            count("absorbed", absorbed);
            count("drawn", !adjustment.moves.draws.is_empty());
        }
        count("short", !reduction.cover_cautions.is_empty());
    }
    for (name, count) in counts {
        assert!(count >= 25, "{name}: {count} of 512");
    }
}
