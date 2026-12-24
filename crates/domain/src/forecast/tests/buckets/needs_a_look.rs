//! What needs a look this month (money redesign §4.6, §10.6), worked by hand in November 2026.

use std::collections::BTreeMap;

use jiff::civil::{Date, date};

use super::super::{
    budget, cash, eur, every, fixed_fund, goal, household, monthly, paid_on, usd, with_cover_months,
};
use super::covers::{from_item, id};
use super::shares_agree::{buckets_of, months_of};
use super::{TODAY, month, quarterly, spent_in};
use crate::forecast::{
    CoverOption, ForecastError, ForecastInput, ForecastStatus, ItemInput, LookEntry, NeedsALook,
    NeedsALookInput, SpentTransaction, compute_free_money, needs_a_look,
};
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::{
    CoverRequest, CoverSource, CurrencyThresholds, EmergencyFunds, IntervalUnit, PlanTier,
    SettlementKind, Thresholds,
};

mod bills_that_lent;
mod following;
mod longer_budgets;
mod properties;

const FIRST: Date = date(2026, 1, 1);

/// Dollars.
fn d(major: i64) -> Money {
    usd(major * 100)
}

fn flexible(name: &str, amount: Money) -> ItemInput {
    budget(monthly(name, amount, FIRST, CategoryId::new()))
}

/// `amount` spent in `item`'s category on the 5th.
fn spend(item: &ItemInput, amount: Money) -> SpentTransaction {
    paid_on(item.category.unwrap(), amount, date(2026, 11, 5))
}

/// A household on `today` with `held` in cash and no emergency fund.
fn at(today: Date, held: Money, items: &[ItemInput], rows: &[SpentTransaction]) -> ForecastInput {
    ForecastInput {
        today,
        as_of: today,
        accounts: vec![cash("Checking", held)],
        emergency_funds: EmergencyFunds::new(),
        items: items.to_vec(),
        category_spent: spent_in(rows, today.first_of_month(), today),
        spent_transactions: rows.to_vec(),
        ..household()
    }
}

/// The list with these many transactions to review and flagged as possible duplicates.
fn look_with(
    input: &ForecastInput,
    thresholds: &Thresholds,
    (to_review, possible_duplicates): (u64, u64),
) -> NeedsALook {
    needs_a_look(&NeedsALookInput {
        forecast: input,
        buckets: &buckets_of(input),
        free_money: &compute_free_money(input).unwrap(),
        months: Some(&months_of(input)),
        thresholds,
        to_review,
        possible_duplicates,
    })
    .unwrap()
}

fn look(input: &ForecastInput) -> Vec<LookEntry> {
    look_with(input, &Thresholds::new(), (0, 0)).entries
}

fn option(from: &ItemInput, available: Money, takes: Money) -> CoverOption {
    CoverOption {
        from: CoverSource::Bucket(id(from)),
        name: Some(from.name.clone()),
        available,
        takes,
        needs_confirmation: false,
        goal_catches_up_by: None,
    }
}

/// Restaurants of 300 with 940 spent, beside what may cover them and what may not. Before them
/// 1,180 is left once 1,180 of plans and the trip's 500 are held: 180 past the fund's 1,000.
struct Evening {
    restaurants: ItemInput,
    clothes: ItemInput,
    hobbies: ItemInput,
    trip: ItemInput,
    input: ForecastInput,
}

impl Evening {
    fn new() -> Self {
        let restaurants = flexible("Restaurants", d(300));
        let clothes = flexible("Clothes", d(80));
        let hobbies = flexible("Hobbies", d(100));
        let rent = monthly("Rent", d(1_000), date(2026, 11, 25), CategoryId::new());
        // Half of its 20 days have gone by.
        let trip = goal(
            "Japan trip",
            d(1_000),
            date(2026, 10, 31),
            date(2026, 11, 20),
            0,
        );
        let items = [&restaurants, &hobbies, &rent, &trip, &clothes].map(Clone::clone);
        let input = ForecastInput {
            emergency_funds: fixed_fund(d(1_000)),
            ..at(
                TODAY,
                d(540 + 1_180 + 500),
                &items,
                &[spend(&restaurants, d(940))],
            )
        };
        Self {
            restaurants,
            clothes,
            hobbies,
            trip,
            input,
        }
    }

    fn sources(&self) -> Vec<CoverOption> {
        let trip = CoverOption {
            needs_confirmation: true,
            goal_catches_up_by: Some(date(2026, 11, 20)),
            ..option(&self.trip, d(500), d(460))
        };
        // It held 1,000 before the restaurants, and holds 540.
        let fund = CoverOption {
            from: CoverSource::EmergencyFund,
            name: None,
            available: d(460),
            goal_catches_up_by: None,
            ..trip
        };
        vec![
            option(&self.clothes, d(80), d(80)),
            option(&self.hobbies, d(100), d(100)),
            trip,
            fund,
        ]
    }
}

#[test]
fn free_money_covers_part_and_the_rest_needs_a_source() {
    let evening = Evening::new();
    let entry = LookEntry::NeedsASource {
        item: id(&evening.restaurants),
        name: "Restaurants".to_owned(),
        over: d(640),
        free_money_covers: Some(d(180)),
        rest: d(460),
        sources: evening.sources(),
    };
    assert_eq!(look(&evening.input), [entry]);
}

/// The fund held 200 before the 640: it paid 200, and 440 are nowhere.
#[test]
fn the_emergency_fund_covers_no_more_than_it_had() {
    let mut evening = Evening::new();
    evening.input.accounts = vec![cash("Checking", d(1_180 + 500 + 200 - 640))];
    let [LookEntry::NeedsASource { rest, sources, .. }] = &look(&evening.input)[..] else {
        panic!("expected one overspend that needs a source");
    };
    let fund = sources.last().unwrap();
    assert_eq!(fund.from, CoverSource::EmergencyFund);
    assert_eq!(
        (*rest, fund.available, fund.takes),
        (d(640), d(200), d(200))
    );

    // With nothing in it to begin with, it has nothing to give.
    evening.input.accounts = vec![cash("Checking", d(0))];
    let [LookEntry::NeedsASource { sources, .. }] = &look(&evening.input)[..] else {
        panic!("expected one overspend that needs a source");
    };
    let is_fund = |one: &CoverOption| one.from == CoverSource::EmergencyFund;
    assert!(!sources.iter().any(is_fund), "an empty fund is offered");
}

#[test]
fn an_emergency_fund_with_no_target_is_no_source() {
    let mut evening = Evening::new();
    evening.input.emergency_funds = EmergencyFunds::new();
    evening.input.accounts = vec![cash("Checking", d(1_180 + 500 - 100))];
    let [
        LookEntry::NeedsASource {
            free_money_covers,
            sources,
            ..
        },
    ] = &look(&evening.input)[..]
    else {
        panic!("expected one overspend that needs a source");
    };
    assert_eq!(*free_money_covers, Some(d(540)));
    let is_fund = |one: &CoverOption| one.from == CoverSource::EmergencyFund;
    assert!(!sources.iter().any(is_fund), "a fund nobody set is offered");
}

/// Free money that has no number covers nothing anyone can name, and the overspend is still there.
#[test]
fn an_overspend_with_no_free_money_number_is_still_listed() {
    let mut evening = Evening::new();
    evening.input.accounts[0].balance = None;
    let answer = look_with(&evening.input, &Thresholds::new(), (0, 0));
    assert_eq!(answer.status, ForecastStatus::Unavailable);
    let mut sources = evening.sources();
    sources.pop();
    sources[2].takes = d(500);
    let entry = LookEntry::NeedsASource {
        item: id(&evening.restaurants),
        name: "Restaurants".to_owned(),
        over: d(640),
        free_money_covers: None,
        rest: d(640),
        sources,
    };
    assert_eq!(answer.entries, [entry], "with every source but the fund");
}

#[test]
fn a_goal_with_no_time_left_is_no_source() {
    for (name, due_on, completed) in [
        ("due today", TODAY, false),
        ("overdue", date(2026, 11, 9), false),
        ("completed", date(2026, 11, 20), true),
    ] {
        let mut evening = Evening::new();
        let schedule = crate::plan::PlanSchedule::Goal {
            start_on: date(2026, 10, 31),
            due_on,
            completed,
        };
        let trip = id(&evening.trip);
        for item in &mut evening.input.items {
            if id(item) == trip {
                item.schedule = schedule;
            }
        }
        evening.input.accounts = vec![cash("Checking", d(1_180))];
        let [LookEntry::NeedsASource { sources, .. }] = &look(&evening.input)[..] else {
            panic!("expected one overspend that needs a source");
        };
        let is_trip = |one: &CoverOption| one.from == CoverSource::Bucket(trip);
        assert!(!sources.iter().any(is_trip), "a goal {name} is offered");
    }
}

/// Clothes of 300 a quarter: from October nothing is held for them in November, so what they give
/// frees nothing, though a cover from them is accepted. From November they lend like any other.
#[test]
fn a_longer_budget_lends_only_in_the_month_of_its_occurrence() {
    for (first, offered) in [(date(2026, 11, 1), true), (date(2026, 10, 1), false)] {
        let restaurants = flexible("Restaurants", d(300));
        let clothes = quarterly(first, CategoryId::new());
        let items = [restaurants.clone(), clothes.clone()];
        // Nothing is free even without the overspend.
        let input = at(TODAY, d(-640), &items, &[spend(&restaurants, d(940))]);
        let request = CoverRequest {
            from: CoverSource::Bucket(id(&clothes)),
            to: id(&restaurants),
            amount: usd(300),
            confirmed: false,
        };
        assert_eq!(buckets_of(&input).check_cover(&request), Ok(()));
        let [LookEntry::NeedsASource { sources, .. }] = &look(&input)[..] else {
            panic!("expected one overspend that needs a source");
        };
        let wanted = option(&clothes, usd(300), usd(300));
        assert_eq!(sources[..] == [wanted], offered, "from {first}");
        assert_eq!(sources.is_empty(), !offered, "from {first}");
    }
}

/// 200 were spent in a category with 300 from October and 300 from November. October's bucket has
/// them, and November's has 300 left, but only November's are held, less the 200.
#[test]
fn a_source_gives_no_more_than_is_held_for_it() {
    let restaurants = flexible("Restaurants", d(300));
    let shared = CategoryId::new();
    let [october, november] = [10, 11].map(|month| quarterly(date(2026, month, 1), shared));
    let items = [restaurants.clone(), october, november.clone()];
    let rows = [spend(&restaurants, d(940)), spend(&november, usd(200))];
    let input = at(TODAY, d(-640), &items, &rows);
    let left = |item: &ItemInput| {
        let buckets = buckets_of(&input).buckets;
        let bucket = buckets.into_iter().find(|one| one.item == id(item));
        bucket.unwrap().left
    };
    assert_eq!(left(&november), usd(300));
    let [LookEntry::NeedsASource { sources, .. }] = &look(&input)[..] else {
        panic!("expected one overspend that needs a source");
    };
    assert_eq!(sources[..], [option(&november, usd(100), usd(100))]);
}

/// The lessons were given 50 that they don't need, and still have their 100 to pay. What they give
/// would come first out of the 50, which are free already.
#[test]
fn a_bucket_with_a_cover_it_does_not_need_is_no_source() {
    let [restaurants, hobbies] = ["Restaurants", "Hobbies"].map(|name| flexible(name, d(300)));
    let lessons = ItemInput {
        tier: Some(PlanTier::Flexible),
        ..monthly("Lessons", d(100), date(2026, 11, 20), CategoryId::new())
    };
    let items = [restaurants.clone(), hobbies.clone(), lessons.clone()];
    let mut input = at(TODAY, d(-640), &items, &[spend(&restaurants, d(940))]);
    let sources_of = |input: &ForecastInput| match look(input).swap_remove(0) {
        LookEntry::NeedsASource { sources, .. } => sources,
        _ => panic!("expected an overspend that needs a source first"),
    };
    let from_lessons = option(&lessons, d(100), d(100));
    let before = [option(&hobbies, d(300), d(300)), from_lessons];
    assert_eq!(sources_of(&input), before);

    input.covers = vec![from_item(&hobbies, &lessons, 5_000)];
    let after = [option(&hobbies, d(250), d(250))];
    assert_eq!(sources_of(&input), after);
}

#[test]
fn the_threshold_is_inclusive() {
    let set = |auto_cover_minor| {
        let set = CurrencyThresholds { auto_cover_minor };
        Thresholds::from([(d(0).currency, set)])
    };
    for (case, thresholds, over, is_auto) in [
        ("at the default", Thresholds::new(), 10_000, true),
        ("past the default", Thresholds::new(), 10_001, false),
        ("back to the default", set(None), 10_000, true),
        ("at one that was set", set(Some(500)), 500, true),
        ("past one that was set", set(Some(500)), 501, false),
        ("with 0 set", set(Some(0)), 1, false),
    ] {
        let restaurants = flexible("Restaurants", d(300));
        let rows = [spend(&restaurants, usd(30_000 + over))];
        let input = at(TODAY, d(5_000), std::slice::from_ref(&restaurants), &rows);
        let (item, over) = (id(&restaurants), usd(over));
        let name = restaurants.name.clone();
        let entry = if is_auto {
            LookEntry::AutoCovered { item, name, over }
        } else {
            LookEntry::CoveredFromFreeMoney { item, name, over }
        };
        let answer = look_with(&input, &thresholds, (0, 0));
        assert_eq!(answer.entries, [entry], "{case}");
    }
}

/// Over by 30, 50 and 200 with 90 free before them: the first two are absorbed whole, and 10 of
/// the third. A small one that free money doesn't absorb is never covered in silence.
#[test]
fn free_money_goes_to_the_smallest_first() {
    let [big, small, middle] = ["Big", "Small", "Middle"].map(|name| flexible(name, d(100)));
    let rows = [
        spend(&big, d(300)),
        spend(&small, d(130)),
        spend(&middle, d(150)),
    ];
    let items = [big.clone(), small.clone(), middle.clone()];
    let entries = look(&at(TODAY, d(90 - 280), &items, &rows));
    let wanted = [
        LookEntry::NeedsASource {
            item: id(&big),
            name: "Big".to_owned(),
            over: d(200),
            free_money_covers: Some(d(10)),
            rest: d(190),
            sources: Vec::new(),
        },
        LookEntry::AutoCovered {
            item: id(&middle),
            name: "Middle".to_owned(),
            over: d(50),
        },
        LookEntry::AutoCovered {
            item: id(&small),
            name: "Small".to_owned(),
            over: d(30),
        },
    ];
    assert_eq!(entries, wanted);

    let entries = look(&at(TODAY, d(-280), &items, &rows));
    let needs = |entry: &LookEntry| matches!(entry, LookEntry::NeedsASource { .. });
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(needs), "one was covered by nothing");
}

/// Plenty of dollars and no euros, and hobbies in dollars with 100 left.
#[test]
fn a_currency_is_never_netted_with_another() {
    let cafes = flexible("Cafes", eur(10_000));
    let hobbies = flexible("Hobbies", d(100));
    let rows = [spend(&cafes, eur(15_000))];
    let mut input = at(TODAY, d(5_000), &[cafes.clone(), hobbies], &rows);
    input.accounts.push(cash("Euros", eur(-5_000)));
    let entry = LookEntry::NeedsASource {
        item: id(&cafes),
        name: "Cafes".to_owned(),
        over: eur(5_000),
        free_money_covers: Some(eur(0)),
        rest: eur(5_000),
        sources: Vec::new(),
    };
    assert_eq!(look(&input), [entry]);
}

/// A weekly bill of 100 paid at 108, 95 and 100, and one settled and one skipped with their own
/// payments beside them.
#[test]
fn bills_over_and_under_are_listed() {
    let mut cleaner = monthly("Cleaner", d(100), date(2026, 11, 2), CategoryId::new());
    cleaner.schedule = every(1, IntervalUnit::Weeks, date(2026, 11, 2));
    let mut items = vec![cleaner.clone()];
    let home = cleaner.category.unwrap();
    let mut rows = vec![
        paid_on(home, d(108), date(2026, 11, 2)),
        paid_on(home, d(95), date(2026, 11, 9)),
        paid_on(home, d(100), date(2026, 11, 16)),
    ];
    for kind in [SettlementKind::Paid, SettlementKind::Skipped] {
        let mut settled = monthly("Settled", d(100), date(2026, 11, 5), CategoryId::new());
        settled.settled.insert(month(TODAY), kind);
        rows.push(spend(&settled, d(105)));
        items.push(settled);
    }
    let entries = look(&at(date(2026, 11, 17), d(5_000), &items, &rows));
    let item = id(&cleaner);
    let differs = |row: usize, day, paid: i64| LookEntry::BillDiffers {
        item,
        name: "Cleaner".to_owned(),
        on: date(2026, 11, day),
        planned: d(100),
        paid: d(paid),
        difference: d(paid - 100),
        transaction: rows[row].transaction,
    };
    let over = LookEntry::AutoCovered {
        item,
        name: "Cleaner".to_owned(),
        over: d(8),
    };
    assert_eq!(entries, [differs(0, 2, 108), differs(1, 9, 95), over]);
}

/// Half of the plan is spent. 7 days of 30 are 233 thousandths, and 8 are 267: 150 last 8 days, so
/// 300 last 16.
#[test]
fn no_heads_up_before_a_quarter_of_the_month() {
    let food = flexible("Groceries", d(300));
    let rows = [spend(&food, d(150))];
    let on = |day| {
        let today = date(2026, 11, day);
        look(&at(today, d(5_000), std::slice::from_ref(&food), &rows))
    };
    assert_eq!(on(7), [], "on the 7th");
    assert_eq!(on(8), [runs_out(&food, 150, 300, 16)], "on the 8th");
    assert_eq!(on(15), [], "on the 15th, half of the month");
}

fn runs_out(item: &ItemInput, spent: i64, planned: i64, day: i8) -> LookEntry {
    LookEntry::AheadOfPace {
        item: id(item),
        name: item.name.clone(),
        spent: d(spent),
        planned: d(planned),
        runs_out_on: date(2026, 11, day),
    }
}

#[test]
fn runs_out_on_is_exact() {
    for (name, spent, day) in [
        ("exactly on the 20th", 150, 20),
        // 300 x 10 / 160 is 18.75.
        ("during the 19th", 160, 19),
        // 300 x 10 / 299 is 10.03.
        ("the day after", 299, 11),
        // 300 x 10 / 101 is 29.7.
        ("on the last day", 101, 30),
    ] {
        let food = flexible("Groceries", d(300));
        let rows = [spend(&food, d(spent))];
        let entries = look(&at(TODAY, d(5_000), std::slice::from_ref(&food), &rows));
        assert_eq!(entries, [runs_out(&food, spent, 300, day)], "{name}");
    }
}

/// One with nothing left has already run out: past its plan it is an overspend.
#[test]
fn a_budget_with_nothing_left_gets_no_heads_up() {
    let food = flexible("Groceries", d(300));
    let rows = [spend(&food, d(300))];
    let input = at(TODAY, d(5_000), std::slice::from_ref(&food), &rows);
    assert_eq!(look(&input), []);
}

#[test]
fn a_long_period_budget_gets_no_heads_up() {
    let clothes = quarterly(date(2026, 11, 1), CategoryId::new());
    let rows = [spend(&clothes, usd(299))];
    let input = at(TODAY, d(5_000), std::slice::from_ref(&clothes), &rows);
    assert_eq!(look(&input), []);
}

/// The trip gives 400 of the 640, and then all 460 that free money doesn't cover.
#[test]
fn a_covered_overspend_is_gone() {
    let mut evening = Evening::new();
    let cover = |evening: &Evening, minor| from_item(&evening.trip, &evening.restaurants, minor);
    let part = cover(&evening, 40_000);
    evening.input.covers = vec![part];
    let [
        LookEntry::NeedsASource {
            over,
            free_money_covers,
            rest,
            ..
        },
    ] = &look(&evening.input)[..]
    else {
        panic!("expected what is left of the overspend");
    };
    let left = (*over, *free_money_covers, *rest);
    assert_eq!(left, (d(240), Some(d(180)), d(60)));

    evening.input.covers = vec![cover(&evening, 46_000)];
    let entry = LookEntry::CoveredFromFreeMoney {
        item: id(&evening.restaurants),
        name: "Restaurants".to_owned(),
        over: d(180),
    };
    assert_eq!(look(&evening.input), [entry], "the rest is covered");
}

#[test]
fn transactions_to_check_and_duplicates_only_when_some() {
    let input = at(TODAY, d(5_000), &[], &[]);
    let entries = |counts| look_with(&input, &Thresholds::new(), counts).entries;
    assert_eq!(entries((0, 0)), []);
    let to_check = LookEntry::TransactionsToCheck { count: 3 };
    let duplicates = LookEntry::PossibleDuplicates { count: 2 };
    assert_eq!(entries((3, 0)), std::slice::from_ref(&to_check));
    assert_eq!(entries((0, 2)), std::slice::from_ref(&duplicates));
    assert_eq!(entries((3, 2)), [to_check, duplicates]);
}

/// One of each. The insurance was given 100 for an overspend that is now 40.
#[test]
fn the_order_is_fixed() {
    let [big, middle, small, food, hobbies] = [
        ("Big", 100),
        ("Middle", 100),
        ("Small", 100),
        ("Groceries", 300),
        ("Hobbies", 500),
    ]
    .map(|(name, planned)| flexible(name, d(planned)));
    let insurance = ItemInput {
        tier: Some(PlanTier::Essentials),
        ..monthly("Insurance", d(1_000), date(2026, 11, 5), CategoryId::new())
    };
    let cover = from_item(&hobbies, &insurance, 10_000);
    let rows = [
        spend(&big, d(1_100)),
        spend(&middle, d(250)),
        spend(&small, d(110)),
        spend(&food, d(150)),
        spend(&insurance, d(1_040)),
    ];
    let items = [
        small.clone(),
        food.clone(),
        big.clone(),
        insurance.clone(),
        middle.clone(),
        hobbies.clone(),
    ];
    // 550 are held for the groceries and the hobbies, and 300 are free before the 1,160.
    let input = with_cover_months(ForecastInput {
        covers: vec![cover],
        ..at(TODAY, d(550 + 300 - 1_160), &items, &rows)
    });
    let entries = look_with(&input, &Thresholds::new(), (2, 1)).entries;
    let wanted = [
        LookEntry::NeedsASource {
            item: id(&big),
            name: "Big".to_owned(),
            over: d(1_000),
            free_money_covers: Some(d(140)),
            rest: d(860),
            sources: vec![
                option(&food, d(150), d(150)),
                option(&hobbies, d(400), d(400)),
            ],
        },
        LookEntry::CoveredFromFreeMoney {
            item: id(&middle),
            name: "Middle".to_owned(),
            over: d(150),
        },
        LookEntry::CoverNotNeeded {
            cover: cover.id,
            to: id(&insurance),
            name: "Insurance".to_owned(),
            unused: d(60),
        },
        runs_out(&food, 150, 300, 20),
        LookEntry::BillDiffers {
            item: id(&insurance),
            name: "Insurance".to_owned(),
            on: date(2026, 11, 5),
            planned: d(1_000),
            paid: d(1_040),
            difference: d(40),
            transaction: rows[4].transaction,
        },
        LookEntry::TransactionsToCheck { count: 2 },
        LookEntry::PossibleDuplicates { count: 1 },
        LookEntry::AutoCovered {
            item: id(&small),
            name: "Small".to_owned(),
            over: d(10),
        },
    ];
    assert_eq!(entries, wanted);
}

/// The list never mixes two days, nor answers for a month that is over.
#[test]
fn parts_of_another_day_are_refused() {
    let evening = Evening::new();
    let (input, buckets) = (&evening.input, buckets_of(&evening.input));
    let free_money = compute_free_money(input).unwrap();
    let mut other_day = free_money.clone();
    other_day.as_of = date(2026, 11, 9);
    let mut past = buckets.clone();
    past.current = false;
    let mut without_funds = buckets.clone();
    without_funds.emergency_funds = None;
    for (name, buckets, free_money) in [
        ("free money of yesterday", &buckets, &other_day),
        ("a past month", &past, &free_money),
        ("no emergency funds", &without_funds, &free_money),
    ] {
        let answer = needs_a_look(&NeedsALookInput {
            forecast: input,
            buckets,
            free_money,
            months: None,
            thresholds: &BTreeMap::new(),
            to_review: 0,
            possible_duplicates: 0,
        });
        assert_eq!(answer, Err(ForecastError::IncompleteInput), "{name}");
    }
}
