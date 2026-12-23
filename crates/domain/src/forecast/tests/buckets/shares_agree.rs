//! Each budget of a category has the same share of its spending in the buckets and in the forecast,
//! so a cover, which moves the plan of one of them, frees or holds the same money in both.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::{Date, date};
use proptest::prelude::{Strategy, prop_assert_eq};
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use proptest::{collection, proptest};

use super::super::properties::{CoverPick, cover_picks, covers_of, input};
use super::super::{budget, every, monthly, paid_on, usd};
use super::covers::{free, from_item, on};
use super::{TODAY, figures, month};
use crate::forecast::reduction::{Reduction, is_stored_budget, pool_key, reduce};
use crate::forecast::{
    Buckets, BucketsInput, CategorySpent, ForecastInput, ItemInput, LineSource, MonthsInput,
    RefundsUndo, compute_buckets, compute_free_money, long_budgets, months_after, record_months,
};
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::{IntervalUnit, PlanDirection, PlanSchedule};

/// Upkeep of 300 a quarter from 1 November and a garden of 100 a month on the 15th share a
/// category; a flexible budget of 100 in its own is over.
struct Home {
    upkeep: ItemInput,
    garden: ItemInput,
    big: ItemInput,
    shared: CategoryId,
    other: CategoryId,
}

impl Home {
    fn new() -> Self {
        let (shared, other) = (CategoryId::new(), CategoryId::new());
        let first = date(2026, 11, 1);
        Self {
            upkeep: budget(ItemInput {
                schedule: every(3, IntervalUnit::Months, first),
                ..monthly("Upkeep", usd(300), first, shared)
            }),
            garden: budget(monthly("Garden", usd(100), date(2026, 11, 15), shared)),
            big: budget(monthly("Big", usd(100), first, other)),
            shared,
            other,
        }
    }

    fn items(&self) -> Vec<ItemInput> {
        vec![self.upkeep.clone(), self.garden.clone(), self.big.clone()]
    }
}

/// The garden gives its 100, then 100 is spent in the category: the garden is over, and the upkeep
/// still has, and needs, its whole 300.
#[test]
fn a_monthly_budget_that_lent_is_over_beside_an_unspent_longer_one() {
    let home = Home::new();
    let cover = from_item(&home.garden, &home.big, 100);
    let mut rows = vec![paid_on(home.other, usd(200), date(2026, 11, 7))];
    let lent = on(TODAY, &home.items(), &rows, &[cover]);
    let need = |answer: &Buckets| 1_000_000 - free(answer);
    assert_eq!(need(&lent), 300);

    rows.push(paid_on(home.shared, usd(100), TODAY));
    let spent = on(TODAY, &home.items(), &rows, &[cover]);
    assert_eq!(figures(&spent, "Upkeep"), [300, 0, 300, 0]);
    assert_eq!(figures(&spent, "Garden"), [0, 100, 0, 100]);
    assert_eq!(need(&spent), 300, "the overspend is no one's plan");
}

/// 150 was spent, 100 of it the garden's: the upkeep has 250 left and gives them all.
#[test]
fn a_longer_budget_frees_all_it_lends_beside_a_monthly_one() {
    let home = Home::new();
    let rows = [
        paid_on(home.other, usd(350), date(2026, 11, 7)),
        paid_on(home.shared, usd(150), date(2026, 11, 8)),
    ];
    let before = on(TODAY, &home.items(), &rows, &[]);
    assert_eq!(figures(&before, "Upkeep"), [300, 50, 250, 0]);
    let cover = from_item(&home.upkeep, &home.big, 250);
    let after = on(TODAY, &home.items(), &rows, &[cover]);
    assert_eq!(figures(&after, "Upkeep"), [50, 50, 0, 0]);
    assert_eq!(free(&after) - free(&before), 250);
}

/// What a stored outflow becomes: 0 a budget of three months dated in `as_of`'s month, 1 a monthly
/// one, on this day of the month; anything else leaves it alone.
type Remade = (u8, i8);

/// The budgets go where `spent` says there was spending, so that they share it.
fn remade(
    item: ItemInput,
    (kind, day): Remade,
    as_of: Date,
    spent: Option<&CategorySpent>,
) -> ItemInput {
    let stored = item.direction == PlanDirection::Outflow
        && matches!(item.source, LineSource::PlannedItem { .. })
        && !matches!(item.schedule, PlanSchedule::Goal { .. });
    let every_months = match kind {
        0 => 3,
        1 => 1,
        _ => return item,
    };
    if !stored {
        return item;
    }
    let anchor_on = date(as_of.year(), as_of.month(), day);
    budget(ItemInput {
        schedule: every(every_months, IntervalUnit::Months, anchor_on),
        settled: BTreeMap::new(),
        category: spent.map_or(item.category, |row| Some(row.category)),
        amount: Money {
            currency: spent.map_or(item.amount.currency, |row| row.currency),
            ..item.amount
        },
        ..item
    })
}

/// A household with many budgets of one month and of three, whose covers name them.
fn many_budgets() -> impl Strategy<Value = ForecastInput> {
    let remakes = collection::vec((0..4_u8, 1..29_i8), 12);
    (input(), remakes, cover_picks()).prop_map(
        |(generated, remakes, picks): (_, _, Vec<CoverPick>)| {
            let ForecastInput { as_of, items, .. } = generated;
            let items: Vec<ItemInput> = items
                .into_iter()
                .zip(remakes)
                .map(|(item, remake)| remade(item, remake, as_of, generated.category_spent.first()))
                .collect();
            ForecastInput {
                today: as_of,
                covers: covers_of(&picks, &items, as_of),
                items: dated_this_month(items, as_of),
                ..generated
            }
        },
    )
}

/// `items` without the longer budgets that have no occurrence in `as_of`'s month: the forecast
/// holds nothing for one then, and leaves its share of the spending to the others.
fn dated_this_month(mut items: Vec<ItemInput>, as_of: Date) -> Vec<ItemInput> {
    let in_month = month(as_of);
    let long: BTreeSet<_> = long_budgets(&items, in_month)
        .unwrap()
        .iter()
        .map(|one| one.item)
        .collect();
    items.retain(|item| {
        let is_long = matches!(item.source, LineSource::PlannedItem { id } if long.contains(&id));
        !is_long || !item.occurrences_in(in_month).is_empty()
    });
    items
}

fn buckets_of(input: &ForecastInput) -> Buckets {
    let in_month = month(input.as_of);
    let months = record_months(MonthsInput {
        today: input.as_of,
        from: in_month,
        through: in_month,
        items: input.items.clone(),
        spent_transactions: input.spent_transactions.clone(),
        refunds: RefundsUndo::ItsMonth,
        this_month: Some(input.clone()),
    });
    compute_buckets(&BucketsInput {
        month: in_month,
        months: Some(months.unwrap()),
        free_money: Some(compute_free_money(input).unwrap()),
        forecast: input.clone(),
        closed_since: BTreeSet::new(),
    })
    .unwrap()
}

fn reduction_of(input: &ForecastInput) -> Reduction {
    reduce(input, months_after(input.as_of, 1), input.as_of).unwrap()
}

proptest! {
    /// Budget by budget, and so category by category, what a bucket has left is what the forecast,
    /// free money and the projection hold for it.
    #[test]
    fn each_budget_needs_what_its_bucket_has_left(input in many_budgets()) {
        let answer = buckets_of(&input);
        let reduction = reduction_of(&input);
        for (item, adjustment) in input.items.iter().zip(&reduction.by_item) {
            let LineSource::PlannedItem { id } = item.source else { continue };
            if !is_stored_budget(item) {
                continue;
            }
            let times = i128::try_from(item.occurrences_in(month(input.as_of)).len()).unwrap();
            let planned = i128::from(item.amount.minor_units) * times;
            let needed = planned - adjustment.reduced_by + adjustment.covered;
            let bucket = answer.buckets.iter().find(|bucket| bucket.item == id);
            let left = bucket.map_or(0, |bucket| i128::from(bucket.left.minor_units));
            prop_assert_eq!(needed, left, "a budget's need is not its bucket's left");
        }
    }

    /// Whose the spending is changes nothing of what a category's budgets need together: what they
    /// plan less what was spent, whichever of them repeats monthly.
    #[test]
    fn who_spent_changes_no_total(input in many_budgets()) {
        let plain = ForecastInput { covers: Vec::new(), ..input };
        let reduction = reduction_of(&plain);
        let mut budgets: BTreeMap<_, (i128, i128)> = BTreeMap::new();
        for (item, adjustment) in plain.items.iter().zip(&reduction.by_item) {
            if let Some(key) = pool_key(item).filter(|_| is_stored_budget(item)) {
                let times = i128::try_from(item.occurrences_in(month(plain.as_of)).len()).unwrap();
                let (planned, reduced_by) = budgets.entry(key).or_default();
                *planned += i128::from(item.amount.minor_units) * times;
                *reduced_by += adjustment.reduced_by;
            }
        }
        for (key, (planned, reduced_by)) in budgets {
            let spent = reduction.left_to_budgets.get(&key).copied().unwrap_or_default();
            prop_assert_eq!(reduced_by, spent.clamp(0, planned), "a category's total moved");
        }
    }
}

/// Households where covers move the plan of a budget that shares its category with one of the
/// other length, and something was spent there, do happen.
#[test]
fn many_budgets_share_categories_and_covers() {
    let mut runner = TestRunner::deterministic();
    let strategy = many_budgets();
    let mut found = 0;
    for _ in 0..512 {
        let input = strategy.new_tree(&mut runner).unwrap().current();
        let reduction = reduction_of(&input);
        let long: BTreeSet<_> = long_budgets(&input.items, month(input.as_of))
            .unwrap()
            .iter()
            .map(|one| one.item)
            .collect();
        let is_long = |item: &ItemInput| matches!(item.source, LineSource::PlannedItem { id } if long.contains(&id));
        let moved = input.items.iter().zip(&reduction.by_item);
        found += usize::from(moved.into_iter().any(|(item, adjustment)| {
            let key = pool_key(item);
            is_stored_budget(item)
                && adjustment.moves.into + adjustment.moves.out_of > 0
                && key.is_some_and(|key| reduction.left_to_budgets.get(&key) > Some(&0))
                && input.items.iter().any(|other| {
                    is_stored_budget(other)
                        && pool_key(other) == key
                        && is_long(other) != is_long(item)
                })
        }));
    }
    assert!(found >= 50, "{found} of 512");
}
