//! A bill with weeks left to pay may lend their money, one that is over too. What it is given goes
//! back there first, so no source is offered for money that would not come off its overspend.

use std::collections::BTreeMap;

use jiff::ToSpan;
use jiff::civil::{Date, date};
use proptest::prelude::{Strategy, any};
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use proptest::{collection, option};

use super::super::super::{
    cash, eur, every, fixed_fund, goal, monthly, paid_on, with_cover_months,
};
use super::super::shares_agree::buckets_of;
use super::properties::{Overspend, overspends};
use super::{TODAY, at, d, flexible, from_item, id, look, spend, usd};
use crate::forecast::{BucketKind, CoverInput, ForecastInput, ItemInput, SpentTransaction};
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::{CoverSource, IntervalUnit, PlanSchedule, PlanTier};

const FIRST_MONDAY: Date = date(2026, 11, 2);

/// 100 on each Monday of November, the 2nd to the 30th: two of them have gone by.
fn lessons() -> ItemInput {
    ItemInput {
        tier: Some(PlanTier::Flexible),
        schedule: every(1, IntervalUnit::Weeks, FIRST_MONDAY),
        ..monthly("Lessons", d(100), FIRST_MONDAY, CategoryId::new())
    }
}

/// The payment of the Monday that is `week` weeks after the first.
fn paid(lessons: &ItemInput, week: i8, minor: i64) -> SpentTransaction {
    let on = date(2026, 11, 2 + 7 * week);
    let amount = Money {
        minor_units: minor,
        ..lessons.amount
    };
    paid_on(lessons.category.unwrap(), amount, on)
}

/// Restaurants over by 640, hobbies with 300 left and lessons, with nothing free.
struct Term {
    restaurants: ItemInput,
    hobbies: ItemInput,
    lessons: ItemInput,
    input: ForecastInput,
}

impl Term {
    /// With `weeks` paid of `lessons`, from the first on.
    fn new(lessons: ItemInput, weeks: &[i64]) -> Self {
        let [restaurants, hobbies] = ["Restaurants", "Hobbies"].map(|name| flexible(name, d(300)));
        let mut rows = vec![spend(&restaurants, d(940))];
        let weeks = (0..).zip(weeks);
        rows.extend(weeks.map(|(week, &major)| paid(&lessons, week, d(major).minor_units)));
        let items = [restaurants.clone(), hobbies.clone(), lessons.clone()];
        let input = at(TODAY, d(-640), &items, &rows);
        Self {
            restaurants,
            hobbies,
            lessons,
            input,
        }
    }

    fn with_covers(&self, covers: &[(&ItemInput, &ItemInput, i64)]) -> ForecastInput {
        let covers = covers.iter();
        with_cover_months(ForecastInput {
            covers: covers
                .map(|&(from, to, major)| from_item(from, to, d(major).minor_units))
                .collect(),
            ..self.input.clone()
        })
    }
}

fn of(input: &ForecastInput, item: &ItemInput) -> Overspend {
    let mut found = overspends(look(input)).into_iter();
    found.find(|one| one.item == id(item)).unwrap()
}

fn lends(input: &ForecastInput, from: &ItemInput, to: &ItemInput) -> bool {
    let mut sources = of(input, to).sources.into_iter();
    sources.any(|source| source.from == CoverSource::Bucket(id(from)))
}

/// They have 400 to pay and are over by 8. They lend what comes off the restaurants' overspend,
/// 340 of the 400 once the hobbies gave 300. Their own 8 stay listed, and nobody is asked for them
/// once they lent: what they were given would go back to what they lent.
#[test]
fn a_bill_that_is_over_lends_what_it_has_left() {
    let term = Term::new(lessons(), &[108]);
    let hobbies = (&term.hobbies, &term.restaurants, 300);
    let input = term.with_covers(&[hobbies]);
    let asked = of(&input, &term.restaurants);
    assert_eq!(asked.rest, d(340));
    let from_lessons = CoverSource::Bucket(id(&term.lessons));
    let offered: Vec<_> = asked
        .sources
        .iter()
        .filter(|source| source.from == from_lessons)
        .map(|source| (source.available, source.takes))
        .collect();
    assert_eq!(offered, [(d(400), d(340))]);

    let input = term.with_covers(&[hobbies, (&term.lessons, &term.restaurants, 340)]);
    let mut buckets = buckets_of(&input).buckets.into_iter();
    let lent = buckets
        .find(|bucket| bucket.item == id(&term.lessons))
        .unwrap();
    assert_eq!((lent.left, lent.over), (d(60), d(8)));
    let found = overspends(look(&input));
    let [own] = found.as_slice() else {
        panic!("expected the lessons alone");
    };
    assert_eq!((own.item, own.rest), (id(&term.lessons), d(8)));
    assert!(own.sources.is_empty(), "the 8 would be asked for again");
}

/// They lent 50 before they were over, so whatever they are given goes to the 50 first.
#[test]
fn an_overspent_bill_with_what_it_lent_left_to_pay_is_offered_nothing() {
    let term = Term::new(lessons(), &[108]);
    let lent = (&term.lessons, &term.restaurants, 50);
    let input = term.with_covers(&[lent]);
    let asked = of(&input, &term.lessons);
    assert_eq!((asked.over, asked.rest), (d(8), d(8)));
    assert!(asked.sources.is_empty(), "the 8 would be asked for again");

    let input = term.with_covers(&[lent, (&term.hobbies, &term.lessons, 50)]);
    let given_back = lends(&input, &term.hobbies, &term.lessons);
    assert!(given_back, "the 8 are all they still miss");
}

/// Two weeks alone, at 108 and 95: nothing is left to pay and 5 were saved. Those come back first
/// of what they lent, and only what they lent past them comes off what they are over.
#[test]
fn a_bill_is_offered_no_more_than_comes_off_its_overspend() {
    let two_weeks = ItemInput {
        schedule: PlanSchedule::Recurring {
            every: 1,
            unit: IntervalUnit::Weeks,
            anchor_on: FIRST_MONDAY,
            end_on: Some(date(2026, 11, 15)),
        },
        ..lessons()
    };
    let term = Term::new(two_weeks, &[108, 95]);
    for (lent, over, takes) in [(5, 8, None), (100, 103, Some(95))] {
        let input = term.with_covers(&[(&term.lessons, &term.restaurants, lent)]);
        let asked = of(&input, &term.lessons);
        assert_eq!((asked.over, asked.rest), (d(over), d(over)), "{lent} lent");
        let takes = Vec::from_iter(takes.map(d));
        let offered: Vec<_> = asked.sources.iter().map(|source| source.takes).collect();
        assert_eq!(offered, takes, "{lent} lent");
    }
}

/// Paid as planned, they were given 20 and lent 50: what they have left is theirs to lend.
#[test]
fn a_bill_that_lent_more_than_it_was_given_is_still_a_source() {
    let term = Term::new(lessons(), &[100]);
    let given = (&term.hobbies, &term.lessons, 20);
    let input = term.with_covers(&[(&term.lessons, &term.restaurants, 50), given]);
    assert!(lends(&input, &term.lessons, &term.restaurants));
    let input = term.with_covers(&[given]);
    assert!(!lends(&input, &term.lessons, &term.restaurants));
}

/// A month of weekly bills and budgets of every tier that may lend to each other and did, some
/// paid at another amount, in two currencies, and often a goal.
pub(super) fn terms() -> impl Strategy<Value = ForecastInput> {
    let item = (
        any::<bool>(),
        1_000..10_000_i64,
        collection::vec(option::weighted(0.8, -9..10_i64), 2),
        0..200_i64,
        any::<bool>(),
        0..8_usize,
        proptest::bool::weighted(0.15),
    );
    (
        collection::vec(item, 2..6),
        collection::vec((any::<u8>(), any::<u8>(), 1..20_000_i64), 0..10),
        -30_000..60_000_i64,
        option::of(0..20_000_i64),
        option::of(1_000..100_000_i64),
    )
        .prop_map(|(picks, covers, cash_held, fund, trip)| {
            let mut rows = Vec::new();
            let mut items = Vec::new();
            for (is_bill, planned, weeks, percent, ends, tier, is_euro) in picks {
                // Mostly the tier that lends to the most.
                let tier = match tier {
                    0 => PlanTier::MustPay,
                    1 => PlanTier::Essentials,
                    _ => PlanTier::Flexible,
                };
                let money = if is_euro { eur } else { usd };
                if !is_bill {
                    let item = ItemInput {
                        tier: Some(tier),
                        ..flexible("Budget", money(planned))
                    };
                    rows.push(spend(&item, money(planned * percent / 100)));
                    items.push(item);
                    continue;
                }
                let item = ItemInput {
                    amount: money(planned),
                    tier: Some(tier),
                    schedule: PlanSchedule::Recurring {
                        every: 1,
                        unit: IntervalUnit::Weeks,
                        anchor_on: FIRST_MONDAY,
                        end_on: ends.then_some(TODAY),
                    },
                    ..lessons()
                };
                for (week, differs) in (0..).zip(weeks) {
                    if let Some(percent) = differs {
                        rows.push(paid(&item, week, planned * (100 + percent) / 100));
                    }
                }
                items.push(item);
            }
            if let Some(minor) = trip {
                let day = |from_today: i64| TODAY.checked_add(from_today.days()).unwrap();
                items.push(goal("Trip", usd(minor), day(-100), day(100), 0));
            }
            let pick = |index: u8| &items[usize::from(index) % items.len()];
            let is_goal = |item: &ItemInput| matches!(item.schedule, PlanSchedule::Goal { .. });
            let covers = covers
                .into_iter()
                .filter(|&(from, to, _)| id(pick(from)) != id(pick(to)) && !is_goal(pick(to)))
                .filter(|&(from, to, _)| pick(from).amount.currency == pick(to).amount.currency)
                .map(|(from, to, minor)| CoverInput {
                    amount: Money {
                        minor_units: minor,
                        ..pick(to).amount
                    },
                    ..from_item(pick(from), pick(to), minor)
                })
                .collect();
            let mut input = at(TODAY, usd(cash_held), &items, &rows);
            input.accounts.push(cash("Euros", eur(cash_held / 2)));
            if let Some(minor) = fund {
                input.emergency_funds = fixed_fund(usd(minor));
            }
            with_cover_months(ForecastInput { covers, ..input })
        })
}

#[test]
fn random_terms_have_bills_that_lent() {
    let mut runner = TestRunner::deterministic();
    let strategy = terms();
    let mut counts = BTreeMap::new();
    for _ in 0..512 {
        let input = strategy.new_tree(&mut runner).unwrap().current();
        let asking = overspends(look(&input));
        let mut buckets = buckets_of(&input).buckets;
        buckets.retain(|bucket| bucket.kind != BucketKind::Budget);
        for bucket in buckets {
            let is_over = bucket.over.minor_units > 0;
            let has_lent = bucket.covered_out.minor_units > bucket.covered_in.minor_units;
            let is_left = bucket.left.minor_units > 0;
            let from = CoverSource::Bucket(bucket.item);
            let mut sources = asking.iter().flat_map(|one| &one.sources);
            for (name, happened) in [
                ("over with some left", is_over && !has_lent && is_left),
                ("over, lent, some left", is_over && has_lent && is_left),
                ("over, lent, none left", is_over && has_lent && !is_left),
                ("a source", sources.any(|source| source.from == from)),
            ] {
                *counts.entry(name).or_insert(0) += usize::from(happened);
            }
        }
    }
    assert_eq!(counts.len(), 4);
    for (name, count) in counts {
        assert!(count >= 25, "{name}: {count} of 512");
    }
}
