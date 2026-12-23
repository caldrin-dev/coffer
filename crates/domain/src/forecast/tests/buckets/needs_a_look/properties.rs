//! Random households: every overspend is listed once, no source is offered or left out wrongly, and
//! free money's share is what free money would have been.

use std::collections::{BTreeMap, BTreeSet};

use jiff::ToSpan;
use jiff::civil::date;
use proptest::prelude::{Strategy, any, prop_assert, prop_assert_eq, prop_oneof};
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use proptest::{collection, option, proptest};

use super::super::super::properties::held;
use super::super::super::{cash, fixed_fund, goal, monthly, usd, with_cover_months};
use super::super::shares_agree::{buckets_of, budgets_from};
use super::super::{TODAY, month, posted_by, spent_in};
use super::bills_that_lent::terms;
use super::{FIRST, at, flexible, id, look, spend};
use crate::forecast::{
    Bucket, BucketKind, Buckets, BucketsInput, Caution, CoverInput, CoverOption, ForecastInput,
    ItemInput, LookEntry, MonthsInput, RefundsUndo, compute_buckets, compute_free_money,
    long_budgets, record_months,
};
use crate::ids::{CategoryId, CoverId, PlannedItemId};
use crate::money::Money;
use crate::plan::{CoverRequest, CoverSource, EmergencyFunds, PlanTier};

/// One overspend as the list gives it.
pub(super) struct Overspend {
    pub(super) item: PlannedItemId,
    pub(super) over: Money,
    /// What free money covers of it, if that is known.
    from_free: Option<i64>,
    pub(super) rest: Money,
    pub(super) sources: Vec<CoverOption>,
}

pub(super) fn overspends(entries: Vec<LookEntry>) -> Vec<Overspend> {
    let of = |entry| match entry {
        LookEntry::NeedsASource {
            item,
            over,
            free_money_covers,
            rest,
            sources,
            ..
        } => Some(Overspend {
            item,
            over,
            from_free: free_money_covers.map(|money| money.minor_units),
            rest,
            sources,
        }),
        LookEntry::CoveredFromFreeMoney { item, over, .. }
        | LookEntry::AutoCovered { item, over, .. } => Some(Overspend {
            item,
            over,
            from_free: Some(over.minor_units),
            rest: Money {
                minor_units: 0,
                ..over
            },
            sources: Vec::new(),
        }),
        _ => None,
    };
    entries.into_iter().filter_map(of).collect()
}

/// Every bucket and goal of `answer`, with what a cover may take from it.
fn could_lend(answer: &Buckets) -> Vec<(CoverSource, Money)> {
    let buckets = answer.buckets.iter().map(|one| (one.item, one.left));
    let goals = answer.goals.iter().map(|one| (one.item, one.set_aside));
    let items = buckets.chain(goals);
    items
        .map(|(item, has)| (CoverSource::Bucket(item), has))
        .collect()
}

/// A plan of this month's budgets and paid bills, each in its own category.
#[derive(Debug, Clone)]
pub(super) struct Month {
    items: Vec<ItemInput>,
    spent: Vec<i64>,
    cash: i64,
    fund: Option<i64>,
}

impl Month {
    /// With all that was spent, or with each item's spending kept to its plan and the cash that
    /// would still be there.
    fn input(&self, without_overspends: bool) -> ForecastInput {
        let mut rows = Vec::new();
        let mut held = self.cash;
        for (item, &spent) in self.items.iter().zip(&self.spent) {
            let excess = (spent - item.amount.minor_units).max(0);
            let removed = if without_overspends { excess } else { 0 };
            held += removed;
            rows.push(spend(item, usd(spent - removed)));
        }
        let mut input = at(TODAY, usd(0), &self.items, &rows);
        input.accounts = vec![cash("Checking", usd(held))];
        input.emergency_funds = self
            .fund
            .map_or_else(EmergencyFunds::new, |minor| fixed_fund(usd(minor)));
        input
    }

    /// With all that was spent, and a goal of 200 halfway to its date.
    pub(super) fn input_with_a_goal(&self) -> ForecastInput {
        let (start_on, due_on) = (date(2026, 10, 31), date(2026, 11, 20));
        let mut input = self.input(false);
        let trip = goal("Trip", usd(20_000), start_on, due_on, 0);
        input.items.push(trip);
        input
    }
}

pub(super) fn months() -> impl Strategy<Value = Month> {
    // A bill is paid within a tenth of its amount, a budget spent up to three times over.
    let item = (100..10_000_i64, 0..300_i64, -9..10_i64, any::<bool>());
    (
        collection::vec(item, 1..7),
        -20_000..60_000_i64,
        option::of(0..20_000_i64),
    )
        .prop_map(|(picks, cash, fund)| {
            let (items, spent) = picks
                .into_iter()
                .map(|(planned, percent, differs, is_bill)| {
                    let share = |percent| planned * percent / 100;
                    if is_bill {
                        let on = date(2026, 11, 5);
                        let bill = monthly("Bill", usd(planned), on, CategoryId::new());
                        (bill, share(100 + differs))
                    } else {
                        (flexible("Budget", usd(planned)), share(percent))
                    }
                })
                .unzip();
            Month {
                items,
                spent,
                cash,
                fund,
            }
        })
}

/// Many budgets, and a goal halfway to its due date: random ones seldom meet an overspend.
pub(super) fn with_a_goal() -> impl Strategy<Value = ForecastInput> {
    budgets_from(0..3).prop_map(|mut input| {
        let start_on = input.as_of.checked_sub(100.days()).unwrap();
        let due_on = input.as_of.checked_add(100.days()).unwrap();
        let trip = goal("Trip", usd(1_000_000), start_on, due_on, 0);
        input.items.push(trip);
        input
    })
}

/// The buckets of the month before `input`'s as they read today, with every payment made since:
/// what the month's own page shows, not what the list works out for itself.
pub(super) fn last_months_buckets(input: &ForecastInput) -> Buckets {
    let day = input.as_of.first_of_month().yesterday().unwrap();
    let asked = month(day);
    let long = long_budgets(&input.items, asked).unwrap();
    let from = long.iter().map(|one| month(one.period.from)).min();
    let rows = &input.spent_transactions;
    let months = record_months(MonthsInput {
        today: input.today,
        from: from.unwrap_or(asked),
        through: asked,
        items: input.items.clone(),
        spent_transactions: rows.clone(),
        refunds: RefundsUndo::ItsMonth,
        this_month: Some(input.clone()),
    })
    .unwrap();
    compute_buckets(&BucketsInput {
        month: asked,
        months: Some(months),
        free_money: None,
        forecast: ForecastInput {
            as_of: day,
            category_spent: spent_in(rows, day.first_of_month(), day),
            spent_transactions: posted_by(rows, day),
            cover_months: None,
            ..input.clone()
        },
        closed_since: BTreeSet::new(),
    })
    .unwrap()
}

/// What `item`'s bucket is over by and no cover took, 0 for a goal.
fn uncovered(buckets: &Buckets, item: PlannedItemId) -> i128 {
    let bucket = buckets.buckets.iter().find(|one| one.item == item);
    bucket.map_or(0, |one| one.uncovered.minor_units.into())
}

proptest! {
    /// Take the overspends away and nothing else: free money is higher by exactly what the list
    /// says it covered, and the emergency fund by what the list says it paid.
    #[test]
    fn free_money_covers_what_it_would_have_been(month in months()) {
        let (with, without) = (month.input(false), month.input(true));
        let row = |input: &ForecastInput| {
            compute_free_money(input).unwrap().currencies.first().cloned()
        };
        let (Some(with_row), Some(without_row)) = (row(&with), row(&without)) else {
            return Ok(());
        };
        let more = |of: &dyn Fn(_) -> Option<Money>| {
            of(without_row.clone()).unwrap().minor_units - of(with_row.clone()).unwrap().minor_units
        };
        let found = overspends(look(&with));
        let covered: i64 = found.iter().map(|one| one.from_free.unwrap()).sum();
        prop_assert_eq!(covered, more(&|row| row.free_money), "free money's share");

        let paid = more(&|row| row.emergency_fund_held);
        for one in found.iter().filter(|one| one.rest.minor_units > 0) {
            let fund = one.sources.iter().find(|source| source.from == CoverSource::EmergencyFund);
            let available = fund.map_or(0, |fund| fund.available.minor_units);
            prop_assert_eq!(available, paid, "the emergency fund's share");
        }
        prop_assert_eq!(overspends(look(&without)).len(), 0, "an overspend that isn't there");
    }

    #[test]
    fn every_overspend_is_listed_once(input in budgets_from(0..3)) {
        let answer = buckets_of(&input);
        let listed = overspends(look(&input));
        // A longer budget is listed for what it is over by past what last month left.
        let last_month = last_months_buckets(&input);
        // Nothing carries from one period into the next.
        let left_over = |bucket: &Bucket| {
            let mut buckets = last_month.buckets.iter();
            let before = buckets.find(|one| {
                one.item == bucket.item && one.period.is_some() && one.period == bucket.period
            });
            before.map_or(0, |one| one.uncovered.minor_units)
        };
        let uncovered = answer.buckets.iter().map(|one| {
            let minor_units = one.uncovered.minor_units - left_over(one);
            (one.item, Money { minor_units, ..one.uncovered })
        });
        let wanted: BTreeMap<_, _> = uncovered.filter(|(_, over)| over.minor_units > 0).collect();
        prop_assert_eq!(listed.len(), wanted.len(), "one is missing or listed twice");
        let found: BTreeMap<_, _> = listed.iter().map(|one| (one.item, one.over)).collect();
        prop_assert!(found == wanted, "an overspend's amount is another");
        for one in &listed {
            let from_free = one.from_free.unwrap_or_default();
            prop_assert_eq!(from_free + one.rest.minor_units, one.over.minor_units, "its parts");
        }
    }

    /// Each source offered is one a cover may take its `takes` from, which frees exactly that. Each
    /// one a cover may take from frees no more than it is offered for, and so nothing if it isn't.
    #[test]
    fn sources_are_what_a_cover_accepts(input in prop_oneof![with_a_goal(), terms()]) {
        let answer = buckets_of(&input);
        let before = held(&input);
        for one in overspends(look(&input)) {
            if one.rest.minor_units == 0 {
                continue;
            }
            let request = |from, takes, confirmed| CoverRequest {
                from,
                to: one.item,
                amount: takes,
                confirmed,
            };
            // The household once a cover of `takes` from `from` is made.
            let with = |from, takes| {
                let mut covers = input.covers.clone();
                covers.push(CoverInput {
                    id: CoverId::new(),
                    month: month(input.as_of),
                    on: input.as_of,
                    from,
                    to: one.item,
                    amount: takes,
                });
                with_cover_months(ForecastInput { covers, ..input.clone() })
            };
            // What that cover gives back to free money.
            let freed = |from, takes| {
                let of = |rows: &BTreeMap<_, (i128, i128)>| {
                    rows.get(&one.over.currency).map_or(0, |(need, aside)| need + aside)
                };
                of(&before) - of(&held(&with(from, takes)))
            };
            for source in &one.sources {
                let asked = request(source.from, source.takes, !source.needs_confirmation);
                let is_accepted = answer.check_cover(&asked).is_ok();
                prop_assert_eq!(is_accepted, !source.needs_confirmation, "the confirmation");
                let asked = request(source.from, source.takes, true);
                prop_assert_eq!(answer.check_cover(&asked), Ok(()), "a source refused");

                let is_fund = source.from == CoverSource::EmergencyFund;
                let wanted = if is_fund { 0 } else { i128::from(source.takes.minor_units) };
                let freed = freed(source.from, source.takes);
                prop_assert_eq!(freed, wanted, "a source frees another amount than it gives");
            }
            // A bill that lent more than it was given gets that back first, which frees money and
            // lowers no overspend of its own: what counts for it is what comes off that.
            let lent = answer.buckets.iter().any(|bucket| {
                bucket.item == one.item
                    && bucket.kind != BucketKind::Budget
                    && bucket.covered_out.minor_units > bucket.covered_in.minor_units
            });
            for (from, has) in could_lend(&answer) {
                let takes = Money {
                    minor_units: has.minor_units.min(one.rest.minor_units),
                    ..has
                };
                if answer.check_cover(&request(from, takes, true)).is_err() {
                    continue;
                }
                let listed = one.sources.iter().find(|source| source.from == from);
                // It gives what it doesn't need first, which is free already.
                let is_from = |to| from == CoverSource::Bucket(to);
                let has_unneeded = answer.cautions.iter().any(
                    |caution| matches!(caution, Caution::CoverNotNeeded { to, .. } if is_from(*to)),
                );
                if has_unneeded {
                    prop_assert!(listed.is_none(), "money that is free already is offered");
                    continue;
                }
                let after = buckets_of(&with(from, takes));
                // A bill that gives what covered it is over again.
                let is_over_again = |id| {
                    uncovered(&after, id) > uncovered(&answer, id)
                        && answer.buckets.iter().any(|one| {
                            one.item == id && one.kind != BucketKind::Budget
                        })
                };
                if matches!(from, CoverSource::Bucket(id) if is_over_again(id)) {
                    prop_assert!(listed.is_none(), "money that a bill needs is offered");
                    continue;
                }
                let offered = listed.map_or(0, |source| i128::from(source.takes.minor_units));
                if !lent {
                    prop_assert!(freed(from, takes) <= offered, "a source could give more");
                    continue;
                }
                // Past what it is offered for, not all that it gives comes off.
                if offered < i128::from(takes.minor_units) {
                    let minor_units = i64::try_from(offered).unwrap() + 1;
                    let more = Money { minor_units, ..takes };
                    let after = buckets_of(&with(from, more));
                    let lowered = uncovered(&answer, one.item) - uncovered(&after, one.item);
                    // A budget free money holds nothing for has nothing to give.
                    let is_there = freed(from, more) > offered;
                    prop_assert!(!is_there || lowered <= offered, "a source could give more");
                }
            }
        }
    }
}

/// The overspends and sources these properties are for do happen.
#[test]
fn random_months_cover_the_cases() {
    let mut runner = TestRunner::deterministic();
    let (strategy, months) = (with_a_goal(), months());
    let mut counts = BTreeMap::from([("bucket", 0), ("goal", 0), ("fund", 0), ("absorbed", 0)]);
    for _ in 0..512 {
        let month = months.new_tree(&mut runner).unwrap().current();
        let in_month = overspends(look(&month.input(false)));
        let input = strategy.new_tree(&mut runner).unwrap().current();
        let found = overspends(look(&input));
        let mut count = |name, happened| *counts.entry(name).or_insert(0) += usize::from(happened);
        let is_absorbed = |one: &Overspend| one.rest.minor_units == 0;
        count("absorbed", in_month.iter().any(is_absorbed));
        let is_fund = |source: &CoverOption| source.from == CoverSource::EmergencyFund;
        let mut in_month = in_month.iter().flat_map(|one| &one.sources);
        count("fund", in_month.any(is_fund));
        let sources = || found.iter().flat_map(|one| &one.sources);
        count(
            "goal",
            sources().any(|source| source.goal_catches_up_by.is_some()),
        );
        count("bucket", sources().any(|source| !source.needs_confirmation));
    }
    for (name, count) in counts {
        assert!(count >= 25, "{name}: {count} of 512");
    }
}

/// Must pay is over by 50 with nothing free: only a goal or the fund may cover it.
#[test]
fn a_bucket_never_lends_to_must_pay() {
    let rent = monthly("Rent", usd(1_000), date(2026, 11, 5), CategoryId::new());
    let food = ItemInput {
        tier: Some(PlanTier::Essentials),
        ..flexible("Groceries", usd(500))
    };
    let items = [
        rent.clone(),
        food,
        monthly("Power", usd(70), FIRST, CategoryId::new()),
        flexible("Hobbies", usd(100)),
    ];
    let input = at(TODAY, usd(0), &items, &[spend(&rent, usd(1_050))]);
    let found = overspends(look(&input));
    let [one] = found.as_slice() else {
        panic!("expected one overspend");
    };
    assert_eq!((one.item, one.rest), (id(&rent), usd(50)));
    assert!(one.sources.is_empty(), "a bucket lends to must pay");
}
