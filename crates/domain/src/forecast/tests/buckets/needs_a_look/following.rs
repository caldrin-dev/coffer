//! What the list says once a source it offered was taken: the same money is never asked for twice.

use std::collections::BTreeMap;

use jiff::civil::date;
use proptest::prelude::{Strategy, any, prop_assert};
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use proptest::{collection, proptest};

use super::super::super::{every, fixed_fund, monthly, paid_on, with_cover_months};
use super::super::month;
use super::bills_that_lent::terms;
use super::from_item;
use super::properties::{Overspend, months, overspends, with_a_goal};
use super::{Evening, TODAY, at, d, flexible, id, look, spend, usd};
use crate::forecast::{CoverInput, ForecastInput, ItemInput, LookEntry, compute_free_money};
use crate::ids::{CategoryId, CoverId, PlannedItemId};
use crate::money::{Currency, Money};
use crate::plan::{CoverSource, IntervalUnit, PlanTier};

/// `input` with a cover made today beside those it has.
fn covered(
    input: &ForecastInput,
    from: CoverSource,
    to: PlannedItemId,
    amount: Money,
) -> ForecastInput {
    let mut covers = input.covers.clone();
    covers.push(CoverInput {
        id: CoverId::new(),
        month: month(input.as_of),
        on: input.as_of,
        from,
        to,
        amount,
    });
    with_cover_months(ForecastInput {
        covers,
        ..input.clone()
    })
}

fn from_the_fund(input: &ForecastInput, to: &ItemInput, amount: Money) -> ForecastInput {
    covered(input, CoverSource::EmergencyFund, id(to), amount)
}

fn absorbed(item: &ItemInput, over: Money) -> LookEntry {
    let (item, name) = (id(item), item.name.clone());
    if over.minor_units <= d(100).minor_units {
        LookEntry::AutoCovered { item, name, over }
    } else {
        LookEntry::CoveredFromFreeMoney { item, name, over }
    }
}

/// Free money covers 180 of the 640. The fund's 460 change neither, so the 180 are still covered.
#[test]
fn a_cover_from_the_emergency_fund_asks_for_nothing_more() {
    let evening = Evening::new();
    let input = from_the_fund(&evening.input, &evening.restaurants, d(460));
    assert_eq!(look(&input), [absorbed(&evening.restaurants, d(180))]);
}

/// Books are over by 20 beside the restaurants' 640: free money covers the 20 and 160, and the
/// fund the other 480.
#[test]
fn a_cover_from_the_emergency_fund_leaves_the_other_overspend_absorbed() {
    let evening = Evening::new();
    let books = flexible("Books", d(50));
    // 1,180 are left before the 660, as in the evening alone.
    let input = beside(&evening, &books, d(70), d(1_180 - 660));
    let [
        LookEntry::NeedsASource { rest, .. },
        LookEntry::AutoCovered { item, .. },
    ] = &look(&input)[..]
    else {
        panic!("expected one that needs a source and one absorbed");
    };
    assert_eq!((*rest, *item), (d(480), id(&books)));

    let input = from_the_fund(&input, &evening.restaurants, d(480));
    let wanted = [
        absorbed(&evening.restaurants, d(160)),
        absorbed(&books, d(20)),
    ];
    assert_eq!(look(&input), wanted);

    // More than its share: what it paid past that is free money's again.
    let whole = from_the_fund(&input, &evening.restaurants, d(160));
    assert_eq!(look(&whole), [absorbed(&books, d(20))]);
}

/// Cash is 200 short of what is held: of the 660 over, the fund paid 460, all the restaurants'. A
/// cover from the fund past that moves nothing, and nobody is asked for more for it.
#[test]
fn a_fund_cover_past_what_the_fund_paid_raises_nothing_when_cash_is_short() {
    let evening = Evening::new();
    let books = flexible("Books", d(50));
    let input = beside(&evening, &books, d(70), d(-200));
    let row = &compute_free_money(&input).unwrap().currencies[0];
    assert_eq!(row.shortfall, Some(d(200)), "the case needs a shortfall");
    let [restaurants, books] = [&evening.restaurants, &books].map(id);
    let asks = |input: &ForecastInput| asked(&overspends(look(input)));
    let both = BTreeMap::from([(restaurants, d(640)), (books, d(20))]);
    assert_eq!(asks(&input), both);

    let part = from_the_fund(&input, &evening.restaurants, d(500));
    let less = BTreeMap::from([(restaurants, d(140)), (books, d(20))]);
    assert_eq!(asks(&part), less);

    let whole = from_the_fund(&input, &evening.restaurants, d(640));
    assert_eq!(asks(&whole), BTreeMap::from([(books, d(20))]));
    let offered = overspends(look(&whole));
    let mut sources = offered.iter().flat_map(|one| &one.sources);
    assert!(sources.all(|source| source.from != CoverSource::EmergencyFund));
}

/// The evening with `books` that spent `spent`, and `left` once all is held and spent.
fn beside(evening: &Evening, books: &ItemInput, spent: Money, left: Money) -> ForecastInput {
    let mut items = evening.input.items.clone();
    items.push(books.clone());
    let rows = [spend(&evening.restaurants, d(940)), spend(books, spent)];
    // 1,180 of plans and the trip's 500 are held.
    let held = usd(left.minor_units + d(1_180 + 500).minor_units);
    ForecastInput {
        emergency_funds: fixed_fund(d(1_000)),
        ..at(TODAY, held, &items, &rows)
    }
}

/// Free money absorbs the books' 200 and none of the restaurants' 640. The trip's 500 leave the
/// restaurants the smaller of the two, and the books are still absorbed.
#[test]
fn a_cover_never_hands_its_question_to_another_overspend() {
    let evening = Evening::new();
    let books = flexible("Books", d(300));
    let input = beside(&evening, &books, d(500), d(1_000 + 200 - 840));
    let restaurants = id(&evening.restaurants);
    let only = |rest| BTreeMap::from([(restaurants, rest)]);
    assert_eq!(asked(&overspends(look(&input))), only(d(640)));

    let trip = CoverSource::Bucket(id(&evening.trip));
    let input = covered(&input, trip, restaurants, d(500));
    assert_eq!(asked(&overspends(look(&input))), only(d(140)));
}

/// Weekly lessons of 100, one paid at 108 and covered by the hobbies, have weeks left to pay.
/// What they lend comes first out of the 8 they were given, so they would be over again.
#[test]
fn a_bill_that_was_covered_is_no_source() {
    let [restaurants, hobbies] = ["Restaurants", "Hobbies"].map(|name| flexible(name, d(300)));
    let mut lessons = ItemInput {
        tier: Some(PlanTier::Flexible),
        ..monthly("Lessons", d(100), date(2026, 11, 2), CategoryId::new())
    };
    lessons.schedule = every(1, IntervalUnit::Weeks, date(2026, 11, 2));
    let items = [restaurants.clone(), hobbies.clone(), lessons.clone()];
    let paid = |amount| {
        let rows = [
            spend(&restaurants, d(940)),
            paid_on(lessons.category.unwrap(), amount, date(2026, 11, 2)),
        ];
        at(TODAY, d(-640), &items, &rows)
    };
    let lends = |input: &ForecastInput| {
        let found = overspends(look(input));
        let one = found.iter().find(|one| one.item == id(&restaurants));
        let mut sources = one.unwrap().sources.iter();
        sources.any(|source| source.from == CoverSource::Bucket(id(&lessons)))
    };
    assert!(lends(&paid(d(100))), "paid as planned");
    let from_hobbies = CoverSource::Bucket(id(&hobbies));
    let input = covered(&paid(d(108)), from_hobbies, id(&lessons), d(8));
    assert!(!lends(&input), "it would be asked about again");
}

/// A month holds 200 covers: past them every source would be refused, so none is offered.
#[test]
fn a_month_full_of_covers_offers_no_source() {
    let evening = Evening::new();
    for (made, is_full) in [(199, false), (200, true)] {
        let one = from_item(&evening.hobbies, &evening.restaurants, 1);
        let covers = (0..made).map(|_| CoverInput {
            id: CoverId::new(),
            ..one
        });
        let input = ForecastInput {
            covers: covers.collect(),
            ..evening.input.clone()
        };
        let answer = super::look_with(&input, &crate::plan::Thresholds::new(), (0, 0));
        assert_eq!(answer.cover_limit_reached, is_full, "after {made}");
        let found = overspends(answer.entries);
        assert_eq!(found.len(), 1, "it is still listed after {made}");
        assert_eq!(found[0].sources.is_empty(), is_full, "after {made}");
    }
}

/// What each overspend that needs a source asks for.
fn asked(found: &[Overspend]) -> BTreeMap<PlannedItemId, Money> {
    let asking = found.iter().filter(|one| one.rest.minor_units > 0);
    asking.map(|one| (one.item, one.rest)).collect()
}

fn total(asked: &BTreeMap<PlannedItemId, Money>, currency: Currency) -> i64 {
    let of_currency = asked.values().filter(|money| money.currency == currency);
    of_currency.map(|money| money.minor_units).sum()
}

/// Takes one offered source after another, in the order `picks` says over and over, until none is
/// offered. Each must take what it gives off what its entry asks for, and raise no other. No
/// overspend asks a source twice, so the list ends. Answers the kinds it took, or what went wrong.
fn follow(mut input: ForecastInput, picks: &[(u8, u8)]) -> Result<Vec<&'static str>, String> {
    let mut found = overspends(look(&input));
    let first = asked(&found);
    let mut from_fund: BTreeMap<Currency, i64> = BTreeMap::new();
    let mut took = Vec::new();
    let mut pairs = Vec::new();
    for &(entry, source) in picks.iter().cycle() {
        let before = asked(&found);
        let offers: Vec<&Overspend> = found.iter().filter(|one| !one.sources.is_empty()).collect();
        if offers.is_empty() {
            break;
        }
        let one = offers[usize::from(entry) % offers.len()];
        let source = &one.sources[usize::from(source) % one.sources.len()];
        let kind = match source.from {
            CoverSource::EmergencyFund => "fund",
            CoverSource::Bucket(_) if source.needs_confirmation => "goal",
            CoverSource::Bucket(_) => "bucket",
        };
        took.push(kind);
        if kind == "fund" {
            let sum = from_fund.entry(source.takes.currency).or_default();
            *sum += source.takes.minor_units;
        }
        if pairs.contains(&(one.item, source.from)) {
            return Err(format!("the same {kind} is asked twice for one overspend"));
        }
        pairs.push((one.item, source.from));
        input = covered(&input, source.from, one.item, source.takes);
        let (to, wanted) = (one.item, one.rest.minor_units - source.takes.minor_units);
        let entries = look(&input);
        let is_new = |entry: &LookEntry| {
            let made = input.covers.last().map(|cover| cover.id);
            matches!(entry, LookEntry::CoverNotNeeded { cover, .. } if Some(*cover) == made)
        };
        if entries.iter().any(is_new) {
            return Err(format!("what a {kind} just gave isn't needed"));
        }
        found = overspends(entries);
        let after = asked(&found);
        if after.get(&to).map_or(0, |rest| rest.minor_units) != wanted {
            return Err(format!("a {kind} doesn't lower its entry by what it gives"));
        }
        for (item, rest) in after {
            let Some(asked) = before.get(&item) else {
                return Err(format!("after a {kind}, another entry needs a source"));
            };
            if rest.minor_units > asked.minor_units {
                return Err(format!("after a {kind}, an entry asks for more"));
            }
        }
    }
    for (currency, taken) in from_fund {
        if taken > total(&first, currency) {
            return Err("the fund gave more than was first asked for".to_owned());
        }
    }
    Ok(took)
}

fn picks() -> impl Strategy<Value = Vec<(u8, u8)>> {
    collection::vec(any::<(u8, u8)>(), 1..6)
}

proptest! {
    /// Bills and budgets of one month, with a fund, a goal and what budgets have left to lend.
    #[test]
    fn no_source_taken_asks_for_more(month in months(), picks in picks()) {
        let answer = follow(month.input_with_a_goal(), &picks);
        prop_assert!(answer.is_ok(), "{:?}", answer);
    }

    /// The same of households with longer budgets, shared categories and covers already made.
    #[test]
    fn no_source_taken_asks_for_more_of_any_household(input in with_a_goal(), picks in picks()) {
        let answer = follow(input, &picks);
        prop_assert!(answer.is_ok(), "{:?}", answer);
    }

    /// The same of weekly bills that lend to budgets and to each other, with weeks left to pay.
    #[test]
    fn no_source_taken_asks_for_more_of_a_bill_that_lent(input in terms(), picks in picks()) {
        let answer = follow(input, &picks);
        prop_assert!(answer.is_ok(), "{:?}", answer);
    }
}

#[test]
fn random_months_take_every_kind_of_source() {
    let mut runner = TestRunner::deterministic();
    let strategy = (months(), picks());
    let mut counts = BTreeMap::from([("bucket", 0), ("goal", 0), ("fund", 0)]);
    for _ in 0..512 {
        let (month, picks) = strategy.new_tree(&mut runner).unwrap().current();
        for kind in follow(month.input_with_a_goal(), &picks).unwrap_or_default() {
            *counts.entry(kind).or_insert(0) += 1;
        }
    }
    for (name, count) in counts {
        assert!(count >= 25, "{name}: {count} of 512");
    }
}
