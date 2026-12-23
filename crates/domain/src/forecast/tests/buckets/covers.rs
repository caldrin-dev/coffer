//! What covers do to a month (money redesign §4.6, §10.2), worked by hand on 10 November.

use jiff::civil::{Date, date};

use super::super::with_cover_months;
use super::super::{budget, cash, eur, every, goal, household, monthly, paid_on, usd};
use super::{
    LAST_OF_OCTOBER, TODAY, figures, food_budget, gathered, month, named, quarterly, rent,
};
use crate::forecast::{
    Buckets, BucketsInput, Caution, CoverInput, ForecastInput, ForecastStatus, GoalBucket,
    ItemInput, LineSource, SpentTransaction, compute_buckets, compute_cash_projection,
    compute_forecast, compute_free_money, goal_draws,
};
use crate::ids::{CategoryId, CoverId, PlannedItemId};
use crate::money::Money;
use crate::plan::{
    CoverRequest, CoverSource, GoalDraw, IntervalUnit, PlanError, PlanSchedule, PlanSpending,
    PlanTier, SettlementKind,
};

pub(super) fn id(item: &ItemInput) -> PlannedItemId {
    match item.source {
        LineSource::PlannedItem { id } => id,
        LineSource::Hypothetical { .. } => panic!("a stored item"),
    }
}

/// A cover made on `on` of what `to` is over.
fn made(on: Date, from: CoverSource, to: &ItemInput, amount: Money) -> CoverInput {
    CoverInput {
        id: CoverId::new(),
        month: month(on),
        on,
        from,
        to: id(to),
        amount,
    }
}

pub(super) fn from_item(from: &ItemInput, to: &ItemInput, minor: i64) -> CoverInput {
    made(TODAY, CoverSource::Bucket(id(from)), to, usd(minor))
}

fn with_covers(
    as_of: Date,
    items: &[ItemInput],
    rows: &[SpentTransaction],
    covers: &[CoverInput],
) -> BucketsInput {
    let mut input = gathered(as_of, items.to_vec(), rows);
    input.forecast = with_cover_months(ForecastInput {
        covers: covers.to_vec(),
        ..input.forecast
    });
    input.free_money = input
        .free_money
        .map(|_| compute_free_money(&input.forecast).unwrap());
    input
}

pub(super) fn on(
    as_of: Date,
    items: &[ItemInput],
    rows: &[SpentTransaction],
    covers: &[CoverInput],
) -> Buckets {
    compute_buckets(&with_covers(as_of, items, rows, covers)).unwrap()
}

pub(super) fn free(answer: &Buckets) -> i64 {
    let dollars = answer
        .totals
        .iter()
        .find(|row| row.currency == usd(0).currency);
    dollars.unwrap().free_money.unwrap().minor_units
}

/// How much more free money there is with `covers` than without.
fn comes_back(items: &[ItemInput], rows: &[SpentTransaction], covers: &[CoverInput]) -> i64 {
    free(&on(TODAY, items, rows, covers)) - free(&on(TODAY, items, rows, &[]))
}

fn only_goal(answer: &Buckets) -> &GoalBucket {
    let [goal] = answer.goals.as_slice() else {
        panic!("expected one goal");
    };
    goal
}

/// Restaurants of 300, of which 364 were spent, and hobbies of 100, untouched.
struct Evening {
    restaurants: ItemInput,
    hobbies: ItemInput,
    rows: Vec<SpentTransaction>,
}

impl Evening {
    fn new() -> Self {
        let (out, play) = (CategoryId::new(), CategoryId::new());
        let first = date(2026, 1, 1);
        Self {
            restaurants: budget(monthly("Restaurants", usd(300), first, out)),
            hobbies: budget(monthly("Hobbies", usd(100), first, play)),
            rows: vec![paid_on(out, usd(364), date(2026, 11, 7))],
        }
    }

    fn items(&self) -> Vec<ItemInput> {
        vec![self.restaurants.clone(), self.hobbies.clone()]
    }

    /// 64 of the hobbies for the restaurants.
    fn cover(&self) -> CoverInput {
        from_item(&self.hobbies, &self.restaurants, 64)
    }
}

/// 1,000 between 31 October and 20 November: 500 set aside by the 10th.
fn trip() -> ItemInput {
    goal(
        "Trip",
        usd(1_000),
        date(2026, 10, 31),
        date(2026, 11, 20),
        0,
    )
}

#[test]
fn a_cover_moves_planned_and_free_money_comes_back() {
    let evening = Evening::new();
    let (items, cover) = (evening.items(), evening.cover());
    let before = on(TODAY, &items, &evening.rows, &[]);
    assert_eq!(figures(&before, "Restaurants"), [300, 364, 0, 64]);
    assert_eq!(named(&before, "Restaurants").uncovered, usd(64));

    let answer = on(TODAY, &items, &evening.rows, &[cover]);
    assert_eq!(figures(&answer, "Restaurants"), [364, 364, 0, 0]);
    assert_eq!(figures(&answer, "Hobbies"), [36, 0, 36, 0]);
    assert_eq!(free(&answer) - free(&before), 64);
    assert_eq!(answer.status, ForecastStatus::Firm);

    let (restaurants, hobbies) = (named(&answer, "Restaurants"), named(&answer, "Hobbies"));
    assert_eq!(
        (restaurants.covered_in, restaurants.covered_out),
        (usd(64), usd(0))
    );
    assert_eq!((hobbies.covered_in, hobbies.covered_out), (usd(0), usd(64)));
    assert_eq!(restaurants.uncovered, usd(0));
    assert_eq!(restaurants.covers, [cover.id], "listed on both sides");
    assert_eq!(hobbies.covers, [cover.id], "listed on both sides");
}

/// The forecast says on each line what a cover did, and its months and the projection follow.
#[test]
fn the_forecast_and_the_projection_apply_the_cover() {
    let evening = Evening::new();
    let input = with_covers(TODAY, &evening.items(), &evening.rows, &[evening.cover()]);
    let forecast = compute_forecast(&ForecastInput {
        horizon_months: 1,
        ..input.forecast.clone()
    })
    .unwrap();
    let covered = |name: &str| {
        let line = forecast.items.iter().find(|line| line.name == name);
        line.unwrap().covered
    };
    assert_eq!(covered("Restaurants"), usd(0), "it only absorbs the excess");
    assert_eq!(covered("Hobbies"), usd(-64));
    // November's hobbies; both of December's fall inside the window too.
    assert_eq!(forecast.months[0].lines[0].outflows, usd(36));
    assert_eq!(forecast.totals[0].planned_outflows, usd(36 + 300 + 100));

    let projection = compute_cash_projection(&input.forecast).unwrap();
    assert_eq!(
        projection.currencies[0].days[0].projected,
        usd(1_000_000 - 36)
    );
}

#[test]
fn a_goal_cover_draws_on_the_goal() {
    let evening = Evening::new();
    let trip = trip();
    let mut items = evening.items();
    items.push(trip.clone());
    let cover = from_item(&trip, &evening.restaurants, 64);

    let answer = on(TODAY, &items, &evening.rows, &[cover]);
    assert_eq!(figures(&answer, "Restaurants"), [364, 364, 0, 0]);
    let drawn = only_goal(&answer);
    assert_eq!(drawn.set_aside, usd(436));
    assert_eq!((drawn.drawn, drawn.short), (usd(64), usd(64)));
    assert_eq!(
        (drawn.spent, drawn.remaining),
        (usd(0), usd(1_000)),
        "a draw buys nothing of the trip"
    );
    assert_eq!(drawn.covers, [cover.id]);
    assert_eq!(comes_back(&items, &evening.rows, &[cover]), 64);
    assert_eq!(answer.status, ForecastStatus::Firm, "a person chose it");
}

/// 600 between 31 October and 30 December, 10 a day, of which 64 were drawn on 10 November. Half of
/// the 50 days to catch up have gone by 5 December: 350 accrued, 32 of them missing. The forecast's
/// window ends past the due date, when the whole 600 is needed.
#[test]
fn a_goal_catches_up_after_the_month() {
    let evening = Evening::new();
    let trip = goal("Trip", usd(600), date(2026, 10, 31), date(2026, 12, 30), 0);
    let cover = from_item(&trip, &evening.restaurants, 64);
    let december = date(2026, 12, 5);
    let input = ForecastInput {
        today: december,
        as_of: december,
        items: vec![evening.restaurants.clone(), trip.clone()],
        covers: vec![cover],
        ..household()
    };
    let row = compute_free_money(&input).unwrap().currencies[0].clone();
    assert_eq!(row.set_aside, usd(318));
    assert_eq!(row.still_need.flexible, usd(300), "a new month's plan");
    let forecast = compute_forecast(&input).unwrap();
    assert_eq!(forecast.totals[0].goals, usd(600));
    let line = forecast.items.iter().find(|line| line.name == "Trip");
    assert_eq!(line.unwrap().goal.as_ref().unwrap().drawn, usd(64));
    let answer = compute_buckets(&BucketsInput {
        month: month(december),
        months: None,
        free_money: Some(compute_free_money(&input).unwrap()),
        forecast: input.clone(),
        ..gathered(TODAY, Vec::new(), &[])
    })
    .unwrap();
    let caught_up = only_goal(&answer);
    assert_eq!((caught_up.drawn, caught_up.short), (usd(64), usd(32)));

    let draws = |on| goal_draws(&input.covers, id(&trip), usd(0).currency, month(on));
    let draw = GoalDraw {
        on: TODAY,
        amount_minor: 64,
    };
    assert_eq!((draws(TODAY), draws(december)), (vec![draw], vec![draw]));
    assert_eq!(draws(LAST_OF_OCTOBER), [], "not before it was made");
}

/// A goal that is due has no day left to catch up on, and a finished one holds nothing.
#[test]
fn a_goal_with_no_time_left_lends_nothing() {
    let evening = Evening::new();
    for (name, due_on, completed, wanted) in [
        ("due tomorrow", date(2026, 11, 11), false, Ok(())),
        ("due today", TODAY, false, Err(PlanError::CoverNotAllowed)),
        (
            "overdue",
            date(2026, 11, 9),
            false,
            Err(PlanError::CoverNotAllowed),
        ),
        (
            "completed",
            date(2026, 11, 20),
            true,
            Err(PlanError::CoverNotAllowed),
        ),
    ] {
        let mut trip = trip();
        trip.schedule = PlanSchedule::Goal {
            start_on: date(2026, 10, 31),
            due_on,
            completed,
        };
        let request = CoverRequest {
            from: CoverSource::Bucket(id(&trip)),
            to: id(&evening.restaurants),
            amount: usd(64),
            confirmed: true,
        };
        let mut items = evening.items();
        items.push(trip);
        let answer = on(TODAY, &items, &evening.rows, &[]);
        assert_eq!(answer.check_cover(&request), wanted, "{name}");
    }
}

#[test]
fn an_emergency_fund_cover_changes_no_number() {
    let evening = Evening::new();
    let items = evening.items();
    let cover = made(
        TODAY,
        CoverSource::EmergencyFund,
        &evening.restaurants,
        usd(50),
    );
    let plain = with_covers(TODAY, &items, &evening.rows, &[]);
    let input = with_covers(TODAY, &items, &evening.rows, &[cover]);
    assert_eq!(input.free_money, plain.free_money);
    let uncovered = ForecastInput {
        covers: Vec::new(),
        ..input.forecast.clone()
    };
    assert_eq!(
        compute_forecast(&input.forecast),
        compute_forecast(&uncovered)
    );
    assert_eq!(
        compute_cash_projection(&input.forecast),
        compute_cash_projection(&uncovered)
    );

    let mut answer = compute_buckets(&input).unwrap();
    let restaurants = &mut answer.buckets[1];
    assert_eq!(restaurants.covered_by_emergency_fund, usd(50));
    assert_eq!(restaurants.uncovered, usd(14), "64 over, 50 of it covered");
    restaurants.covered_by_emergency_fund = usd(0);
    restaurants.uncovered = usd(64);
    restaurants.covers.clear();
    assert_eq!(answer, compute_buckets(&plain).unwrap(), "all the rest");
}

/// Must pay receives, from a goal: flexible money never lends to it.
#[test]
fn a_cover_to_a_paid_bill_absorbs_its_overspend() {
    let home = CategoryId::new();
    let insurance = rent(home);
    let trip = trip();
    let items = [insurance.clone(), trip.clone()];
    let rows = [paid_on(home, usd(1_080), date(2026, 11, 5))];
    let cover = from_item(&trip, &insurance, 80);
    let answer = on(TODAY, &items, &rows, &[cover]);
    assert_eq!(figures(&answer, "Rent"), [1_080, 1_080, 0, 0]);
    assert_eq!(comes_back(&items, &rows, &[cover]), 80);
}

/// Covers of 60 and 40 for a rent paid 100 too much, then only 50 too much: the 40 made last and 10
/// of the 60 pay for nothing, and are free.
#[test]
fn what_a_bill_no_longer_needs_of_its_covers_is_said() {
    let home = CategoryId::new();
    let (insurance, trip) = (rent(home), trip());
    let items = [insurance.clone(), trip.clone()];
    let covers = [60, 40].map(|minor| from_item(&trip, &insurance, minor));
    let paid = |minor| [paid_on(home, usd(minor), date(2026, 11, 5))];
    assert_eq!(on(TODAY, &items, &paid(1_100), &covers).cautions, []);

    let answer = on(TODAY, &items, &paid(1_050), &covers);
    let unused = |cover: &CoverInput, minor| Caution::CoverNotNeeded {
        cover: cover.id,
        to: id(&insurance),
        unused: usd(minor),
    };
    assert_eq!(
        answer.cautions,
        [unused(&covers[0], 10), unused(&covers[1], 40)]
    );
    assert_eq!(answer.status, ForecastStatus::Provisional);
    assert_eq!(comes_back(&items, &paid(1_050), &covers), 100);
}

/// The hobbies gave 64 of their 100, then spent 80.
#[test]
fn a_source_that_spends_more_later_is_over() {
    let evening = Evening::new();
    let play = evening.hobbies.category.unwrap();
    let mut rows = evening.rows.clone();
    rows.push(paid_on(play, usd(80), date(2026, 11, 9)));
    let answer = on(TODAY, &evening.items(), &rows, &[evening.cover()]);
    assert_eq!(figures(&answer, "Hobbies"), [36, 80, 0, 44]);
    assert_eq!(
        comes_back(&evening.items(), &rows, &[evening.cover()]),
        20,
        "only what the hobbies had left"
    );
}

/// The plan of the hobbies is lowered to 30 after they gave 64.
#[test]
fn a_cover_never_makes_a_need_negative() {
    let mut evening = Evening::new();
    let cover = evening.cover();
    evening.hobbies.amount = usd(30);
    let answer = on(TODAY, &evening.items(), &evening.rows, &[cover]);
    assert_eq!(figures(&answer, "Hobbies"), [0, 0, 0, 0]);
    assert_eq!(figures(&answer, "Restaurants"), [330, 364, 0, 34]);
    assert_eq!(comes_back(&evening.items(), &evening.rows, &[cover]), 30);
    assert_eq!(answer.status, ForecastStatus::Provisional);
    assert_eq!(answer.cautions, [short(&cover, 34)]);
}

fn short(cover: &CoverInput, missing: i64) -> Caution {
    let CoverSource::Bucket(from) = cover.from else {
        panic!("a cover from an item");
    };
    Caution::CoverFallsShort {
        cover: cover.id,
        from,
        to: cover.to,
        missing: Money {
            minor_units: missing,
            currency: cover.amount.currency,
        },
    }
}

/// Each change leaves the numbers as they are without the cover, and says so.
#[test]
fn a_cover_the_plan_no_longer_allows_moves_nothing() {
    let evening = Evening::new();
    let cover = evening.cover();
    let in_euros = |item: &ItemInput| ItemInput {
        amount: eur(item.amount.minor_units),
        ..item.clone()
    };
    let must_pay = ItemInput {
        tier: Some(PlanTier::MustPay),
        ..evening.hobbies.clone()
    };
    let bill_later = ItemInput {
        tier: Some(PlanTier::MustPay),
        ..evening.restaurants.clone()
    };
    let (restaurants, hobbies) = (evening.restaurants.clone(), evening.hobbies.clone());
    for (name, items) in [
        ("the source is paused", vec![restaurants.clone()]),
        ("the target is paused", vec![hobbies.clone()]),
        (
            "the source must be paid",
            vec![restaurants.clone(), must_pay],
        ),
        ("the target must be paid", vec![bill_later, hobbies.clone()]),
        (
            "the source is in euros",
            vec![restaurants.clone(), in_euros(&hobbies)],
        ),
        (
            "the target is in euros",
            vec![in_euros(&restaurants), hobbies],
        ),
    ] {
        let mut plain = with_covers(TODAY, &items, &evening.rows, &[]).forecast;
        plain.accounts.push(cash("Euros", eur(1_000)));
        let changed = ForecastInput {
            covers: vec![cover],
            ..plain.clone()
        };
        let free = compute_free_money(&changed).unwrap();
        assert_eq!(
            free.currencies,
            compute_free_money(&plain).unwrap().currencies,
            "{name}"
        );
        assert_eq!(free.cautions, [short(&cover, 64)], "{name}");
        assert_eq!(free.status, ForecastStatus::Provisional, "{name}");
    }
}

/// The trip is deleted: the overspend is uncovered again. The restaurants are: the trip gave.
#[test]
fn a_goal_or_its_target_gone_is_said() {
    let evening = Evening::new();
    let trip = trip();
    let cover = from_item(&trip, &evening.restaurants, 64);
    let without_trip = on(TODAY, &evening.items(), &evening.rows, &[cover]);
    assert_eq!(named(&without_trip, "Restaurants").uncovered, usd(64));
    assert_eq!(without_trip.cautions, [short(&cover, 64)]);

    let alone = on(TODAY, &[trip], &evening.rows, &[cover]);
    assert_eq!(only_goal(&alone).set_aside, usd(436));
    assert_eq!(alone.cautions, [short(&cover, 64)]);
}

/// The hobbies give 64, then 50 of the 36 they have left.
#[test]
fn two_covers_on_one_source_never_give_more_than_it_plans() {
    let evening = Evening::new();
    let kids = CategoryId::new();
    let clothes = budget(monthly("Kids", usd(10), date(2026, 1, 1), kids));
    let mut items = evening.items();
    items.push(clothes.clone());
    let mut rows = evening.rows.clone();
    rows.push(paid_on(kids, usd(60), date(2026, 11, 8)));
    let covers = [evening.cover(), from_item(&evening.hobbies, &clothes, 50)];
    let answer = on(TODAY, &items, &rows, &covers);
    assert_eq!(figures(&answer, "Restaurants"), [364, 364, 0, 0]);
    assert_eq!(figures(&answer, "Hobbies"), [0, 0, 0, 0]);
    assert_eq!(figures(&answer, "Kids"), [46, 60, 0, 14]);
    assert_eq!(answer.cautions, [short(&covers[1], 14)]);
    assert_eq!(comes_back(&items, &rows, &covers), 100);
}

/// The hobbies gave 64, spent their 100, and the 64 they were then over came from the clothes.
#[test]
fn covers_chain() {
    let evening = Evening::new();
    let clothes = food_budget(400, CategoryId::new());
    let mut items = evening.items();
    items.push(clothes.clone());
    let mut rows = evening.rows.clone();
    let play = evening.hobbies.category.unwrap();
    rows.push(paid_on(play, usd(100), date(2026, 11, 9)));
    let covers = [evening.cover(), from_item(&clothes, &evening.hobbies, 64)];
    let answer = on(TODAY, &items, &rows, &covers);
    assert_eq!(figures(&answer, "Restaurants"), [364, 364, 0, 0]);
    assert_eq!(figures(&answer, "Hobbies"), [100, 100, 0, 0]);
    assert_eq!(figures(&answer, "Groceries"), [336, 0, 336, 0]);
    assert_eq!(comes_back(&items, &rows, &covers), 64);
}

/// 100 of the 364 came back after the cover: the restaurants have it to spend again.
#[test]
fn a_target_refunded_after_its_cover_has_it_left() {
    let evening = Evening::new();
    let out = evening.restaurants.category.unwrap();
    let mut rows = evening.rows.clone();
    rows.push(paid_on(out, usd(-100), date(2026, 11, 9)));
    let answer = on(TODAY, &evening.items(), &rows, &[evening.cover()]);
    assert_eq!(figures(&answer, "Restaurants"), [364, 264, 100, 0]);
    assert_eq!(comes_back(&evening.items(), &rows, &[evening.cover()]), 0);
}

/// A flexible gym of 50 on the 25th gave 20. Unpaid it needs 30; paid in full it is over by 20;
/// paid 46, by 16; skipped or settled as paid, it needs nothing.
#[test]
fn a_bill_that_gave_is_read_by_what_became_of_it() {
    let evening = Evening::new();
    let sport = CategoryId::new();
    let gym = ItemInput {
        tier: Some(PlanTier::Flexible),
        ..monthly("Gym", usd(50), date(2026, 11, 8), sport)
    };
    let settled = |kind| {
        let mut gym = gym.clone();
        gym.settled.insert(month(TODAY), kind);
        gym
    };
    let cover = from_item(&gym, &evening.restaurants, 20);
    for (name, gym, paid, wanted) in [
        ("unpaid", gym.clone(), None, [30, 0, 30, 0]),
        ("paid in full", gym.clone(), Some(50), [30, 50, 0, 20]),
        ("paid for less", gym.clone(), Some(46), [30, 46, 0, 16]),
        (
            "skipped",
            settled(SettlementKind::Skipped),
            None,
            [30, 0, 0, 0],
        ),
        (
            "settled as paid",
            settled(SettlementKind::Paid),
            None,
            [30, 50, 0, 20],
        ),
    ] {
        let items = [evening.restaurants.clone(), gym];
        let mut rows = evening.rows.clone();
        rows.extend(paid.map(|minor| paid_on(sport, usd(minor), date(2026, 11, 8))));
        let answer = on(TODAY, &items, &rows, &[cover]);
        assert_eq!(figures(&answer, "Gym"), wanted, "{name}");
    }
}

/// 100 a week, of which the 16th, the 23rd and the 30th are to come: the last ones give first, so
/// that the cash is never shown higher than it may be.
#[test]
fn a_bill_gives_from_its_last_dates() {
    let evening = Evening::new();
    let home = CategoryId::new();
    let cleaner = ItemInput {
        schedule: every(1, IntervalUnit::Weeks, date(2026, 11, 2)),
        tier: Some(PlanTier::Flexible),
        ..monthly("Cleaner", usd(100), date(2026, 11, 2), home)
    };
    let items = [evening.restaurants.clone(), cleaner.clone()];
    let mut rows = evening.rows.clone();
    rows.push(paid_on(home, usd(100), date(2026, 11, 2)));
    rows.push(paid_on(home, usd(100), date(2026, 11, 9)));
    let cover = from_item(&cleaner, &evening.restaurants, 150);
    let input = with_covers(TODAY, &items, &rows, &[cover]);
    let projection = compute_cash_projection(&input.forecast).unwrap();
    let days = &projection.currencies[0].days;
    let outflows = [16, 23, 30].map(|day| {
        let found = days.iter().find(|row| row.on == date(2026, 11, day));
        found.unwrap().outflows.minor_units
    });
    assert_eq!(outflows, [100, 50, 0]);
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(figures(&answer, "Cleaner"), [350, 200, 150, 0]);
}

/// Two budgets share a category: the later one has the excess, and a cover of it changes neither
/// one's share of the spending.
#[test]
fn a_cover_moves_no_spending() {
    let evening = Evening::new();
    let shared = CategoryId::new();
    let earlier = budget(monthly("Earlier", usd(100), date(2026, 1, 1), shared));
    let later = budget(monthly("Later", usd(200), date(2026, 1, 5), shared));
    let items = [earlier, later.clone(), evening.hobbies.clone()];
    let rows = [paid_on(shared, usd(350), date(2026, 11, 7))];
    let cover = from_item(&evening.hobbies, &later, 50);
    let answer = on(TODAY, &items, &rows, &[cover]);
    assert_eq!(figures(&answer, "Earlier"), [100, 100, 0, 0]);
    assert_eq!(figures(&answer, "Later"), [250, 250, 0, 0]);
    assert_eq!(comes_back(&items, &rows, &[cover]), 50);
}

/// October's cover is October's. November starts from its own plan, and what November covers
/// changes nothing of October.
#[test]
fn a_finished_month_keeps_its_covers() {
    let evening = Evening::new();
    let out = evening.restaurants.category.unwrap();
    let rows = [paid_on(out, usd(340), date(2026, 10, 7))];
    let from = CoverSource::Bucket(id(&evening.hobbies));
    let octobers = made(date(2026, 10, 9), from, &evening.restaurants, usd(40));
    let covers = [octobers, evening.cover()];
    let items = evening.items();

    let october = on(LAST_OF_OCTOBER, &items, &rows, &covers);
    assert_eq!(figures(&october, "Restaurants"), [340, 340, 0, 0]);
    assert_eq!(figures(&october, "Hobbies"), [60, 0, 60, 0]);
    assert_eq!(named(&october, "Hobbies").covers, [octobers.id]);

    let november = on(TODAY, &items, &rows, &covers[..1]);
    assert_eq!(figures(&november, "Hobbies"), [100, 0, 100, 0]);
    assert_eq!(named(&november, "Hobbies").covers, []);
}

/// Clothes of 300 from September to November gave 50 in October: they plan 250 for the period
/// from then on. Free money holds nothing for them in November, so no cover from them frees any.
#[test]
fn a_longer_budget_keeps_its_covers_for_its_period() {
    let evening = Evening::new();
    let clothes = quarterly(date(2026, 9, 15), CategoryId::new());
    let mut items = evening.items();
    items.push(clothes.clone());
    let from = CoverSource::Bucket(id(&clothes));
    let octobers = made(date(2026, 10, 9), from, &evening.restaurants, usd(50));
    let answer = on(TODAY, &items, &evening.rows, &[octobers]);
    assert_eq!(figures(&answer, "Clothes"), [250, 0, 250, 0]);
    assert_eq!(figures(&answer, "Restaurants"), [300, 364, 0, 64]);

    let november = from_item(&clothes, &evening.restaurants, 64);
    let both = [octobers, november];
    let answer = on(TODAY, &items, &evening.rows, &both);
    assert_eq!(figures(&answer, "Clothes"), [186, 0, 186, 0]);
    assert_eq!(figures(&answer, "Restaurants"), [364, 364, 0, 0]);
    assert_eq!(comes_back(&items, &evening.rows, &both), 0);
}

/// Clothes of 300 were over by 50, in a period begun in September or this month.
#[test]
fn a_longer_budget_can_be_covered() {
    for anchor_on in [date(2026, 9, 15), date(2026, 11, 3)] {
        let evening = Evening::new();
        let wardrobe = CategoryId::new();
        let clothes = quarterly(anchor_on, wardrobe);
        let items = [clothes.clone(), evening.hobbies.clone()];
        let rows = [paid_on(wardrobe, usd(350), date(2026, 11, 7))];
        let cover = from_item(&evening.hobbies, &clothes, 50);
        let answer = on(TODAY, &items, &rows, &[cover]);
        assert_eq!(figures(&answer, "Clothes"), [350, 350, 0, 0]);
        assert_eq!(comes_back(&items, &rows, &[cover]), 50);
    }
}

/// The checks read the month after the covers it already has.
#[test]
fn a_new_cover_is_checked_against_the_month() {
    let evening = Evening::new();
    let trip = trip();
    let home = CategoryId::new();
    let mut items = evening.items();
    items.extend([trip.clone(), rent(home)]);
    let request = |from: &ItemInput, minor| CoverRequest {
        from: CoverSource::Bucket(id(from)),
        to: id(&evening.restaurants),
        amount: usd(minor),
        confirmed: false,
    };
    let plain = on(TODAY, &items, &evening.rows, &[]);
    let hobbies = &evening.hobbies;
    assert_eq!(plain.check_cover(&request(hobbies, 64)), Ok(()));
    let too_large = Err(PlanError::CoverTooLarge);
    assert_eq!(plain.check_cover(&request(hobbies, 65)), too_large);
    assert_eq!(
        plain.check_cover(&request(&items[3], 64)),
        Err(PlanError::CoverFromMustPay)
    );
    assert_eq!(
        plain.check_cover(&request(&trip, 64)),
        Err(PlanError::CoverNeedsConfirmation)
    );
    let paused = budget(monthly("Paused", usd(100), date(2026, 1, 1), home));
    assert_eq!(
        plain.check_cover(&request(&paused, 64)),
        Err(PlanError::CoverNotAllowed)
    );
    for to in [&trip, &paused] {
        let to = CoverRequest {
            to: id(to),
            ..request(hobbies, 64)
        };
        assert_eq!(plain.check_cover(&to), Err(PlanError::CoverTargetNotBucket));
    }

    let fund = made(
        TODAY,
        CoverSource::EmergencyFund,
        &evening.restaurants,
        usd(40),
    );
    let after = on(TODAY, &items, &evening.rows, &[fund]);
    assert_eq!(after.check_cover(&request(hobbies, 24)), Ok(()));
    assert_eq!(after.check_cover(&request(hobbies, 25)), too_large);
}

/// A flexible one-off is a bucket like another, and one marked as a budget stays a one-off.
#[test]
fn a_one_off_gives_what_it_has_not_paid() {
    let evening = Evening::new();
    let show = ItemInput {
        spending: Some(PlanSpending::Budget),
        tier: Some(PlanTier::Flexible),
        ..super::one_off("Show", usd(80), date(2026, 11, 20), CategoryId::new())
    };
    let items = [evening.restaurants.clone(), show.clone()];
    let cover = from_item(&show, &evening.restaurants, 64);
    let answer = on(TODAY, &items, &evening.rows, &[cover]);
    assert_eq!(figures(&answer, "Show"), [16, 0, 16, 0]);
    assert_eq!(comes_back(&items, &evening.rows, &[cover]), 64);
}
