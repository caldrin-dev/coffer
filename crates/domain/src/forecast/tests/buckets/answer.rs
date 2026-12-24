//! What the answer says beside each bucket: goals, emergency funds, totals and status, its order
//! and shape, and the input it refuses.

use jiff::civil::date;

use super::super::{
    budget, cash, currency, eur, fixed_fund, goal, hypothetical, inflow, monthly, one_off, paid_on,
    usd,
};
use super::{
    LAST_OF_OCTOBER, TODAY, food_budget, gathered, month, named, quarterly, rent, rent_from,
    this_month,
};
use crate::forecast::{
    AccountInput, Blocker, BucketTotals, BucketsInput, Caution, EmergencyFundBucket, ForecastError,
    ForecastStatus, ItemInput, compute_buckets, compute_free_money,
};
use crate::ids::CategoryId;
use crate::plan::{PlanSchedule, PlanTier};

/// From 1 November to 21 November, 20 days: on the 10th, 9 of them have passed.
#[test]
fn goals_show_set_aside_and_remaining() {
    let (start_on, due_on) = (date(2026, 11, 1), date(2026, 11, 21));
    let mut done = goal("Bike", usd(500), start_on, due_on, 480);
    done.schedule = PlanSchedule::Goal {
        start_on,
        due_on,
        completed: true,
    };
    let input = gathered(
        TODAY,
        vec![goal("Trip", usd(2_000), start_on, due_on, 300), done],
        &[],
    );
    let answer = compute_buckets(&input).unwrap();

    assert_eq!(answer.buckets, []);
    let [bike, trip] = answer.goals.as_slice() else {
        panic!("expected two goals");
    };
    assert_eq!((trip.name.as_str(), trip.completed), ("Trip", false));
    assert_eq!((trip.start_on, trip.due_on), (start_on, due_on));
    assert_eq!(
        [trip.target, trip.set_aside, trip.spent, trip.remaining],
        [2_000, 600, 300, 1_700].map(usd)
    );
    assert!(bike.completed);
    assert_eq!(
        [bike.target, bike.set_aside, bike.spent, bike.remaining],
        [500, 0, 480, 20].map(usd),
        "a completed goal holds nothing back"
    );
    assert_eq!(
        input.free_money.unwrap().currencies[0].set_aside,
        usd(600),
        "as free money counts them"
    );
}

/// This month the fund and free money are there. In October they aren't, even handed over.
#[test]
fn a_past_month_has_no_emergency_fund_and_no_pace() {
    let food = CategoryId::new();
    let items = vec![food_budget(300, food)];
    let mut november = gathered(TODAY, items.clone(), &[]);
    november.forecast.emergency_funds = fixed_fund(usd(5_000));
    november.free_money = Some(compute_free_money(&november.forecast).unwrap());
    let answer = compute_buckets(&november).unwrap();
    assert!(answer.current);
    assert_eq!(
        answer.emergency_funds,
        Some(vec![EmergencyFundBucket {
            currency: currency("USD"),
            target: Some(usd(5_000)),
            held: Some(usd(5_000)),
        }])
    );
    assert_eq!(answer.totals[0].free_money, Some(usd(994_700)));

    let october = compute_buckets(&BucketsInput {
        free_money: november.free_money,
        ..gathered(LAST_OF_OCTOBER, items, &[])
    })
    .unwrap();
    assert!(!october.current);
    assert_eq!(october.emergency_funds, None);
    assert_eq!(october.totals[0].free_money, None);
    assert_eq!(named(&october, "Groceries").pace, None);
}

#[test]
fn a_currency_without_a_target_has_none() {
    let mut input = gathered(TODAY, Vec::new(), &[]);
    input.forecast.emergency_funds.clear();
    input.free_money = Some(compute_free_money(&input.forecast).unwrap());
    assert_eq!(
        compute_buckets(&input).unwrap().emergency_funds,
        Some(vec![EmergencyFundBucket {
            currency: currency("USD"),
            target: None,
            held: Some(usd(0)),
        }])
    );
}

/// This month says what free money says. A past month says nothing of today or of a fund it
/// doesn't show, and still says what makes its own numbers doubtful.
#[test]
fn the_status_is_about_the_month() {
    let home = CategoryId::new();
    let mut input = gathered(TODAY, vec![rent(home)], &[]);
    let answer = compute_buckets(&input).unwrap();
    let free = input.free_money.clone().unwrap();
    assert_eq!(answer.status, ForecastStatus::Provisional);
    assert_eq!(
        (answer.status, answer.blockers, answer.cautions),
        (free.status, free.blockers, free.cautions)
    );

    let paid = [
        paid_on(home, usd(1_000), date(2026, 9, 5)),
        paid_on(home, usd(1_000), date(2026, 10, 5)),
    ];
    let rent = rent_from(date(2026, 9, 5), home);
    input = gathered(LAST_OF_OCTOBER, vec![rent.clone()], &paid);
    input.forecast.emergency_funds.clear();
    let october = compute_buckets(&input).unwrap();
    assert_eq!(october.cautions, []);
    assert_eq!(october.status, ForecastStatus::Firm);

    input = gathered(LAST_OF_OCTOBER, vec![rent], &paid[..1]);
    let unpaid = compute_buckets(&input).unwrap();
    assert!(matches!(
        unpaid.cautions.as_slice(),
        [Caution::BillNotSeen { .. }]
    ));
    assert_eq!(unpaid.status, ForecastStatus::Provisional);
}

/// With no balance by then, nothing says what October spent. Two currencies block nothing.
#[test]
fn a_past_month_without_a_balance_is_unavailable() {
    let bare = AccountInput {
        balance: None,
        ..cash("Checking", usd(0))
    };
    let mut input = gathered(LAST_OF_OCTOBER, vec![rent(CategoryId::new())], &[]);
    input.forecast.accounts = vec![bare.clone()];
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(answer.status, ForecastStatus::Unavailable);
    assert!(matches!(
        answer.blockers.as_slice(),
        [Blocker::BalanceMissing { .. }]
    ));

    input.forecast.accounts = vec![bare, cash("Euros", eur(10))];
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(answer.status, ForecastStatus::Provisional);
    assert_eq!(answer.blockers.len(), 1, "two currencies are no blocker");
}

/// Must pay, essentials, flexible, then by name. Income, what-ifs and other months aren't buckets.
#[test]
fn buckets_are_ordered_by_tier_then_name() {
    let category = CategoryId::new;
    let tiered = |name: &str, tier| ItemInput {
        tier: Some(tier),
        ..budget(monthly(name, usd(10), date(2026, 1, 1), category()))
    };
    let first = date(2026, 11, 1);
    let answer = this_month(
        vec![
            tiered("Hobbies", PlanTier::Flexible),
            tiered("Books", PlanTier::Flexible),
            tiered("Fuel", PlanTier::Essentials),
            tiered("Water", PlanTier::MustPay),
            inflow(monthly("Pay", usd(10), first, category())),
            hypothetical(0, one_off("What if", usd(10), first, category())),
            one_off("December", usd(10), date(2026, 12, 1), category()),
        ],
        &[],
    );
    let names: Vec<&str> = answer
        .buckets
        .iter()
        .map(|bucket| bucket.name.as_str())
        .collect();
    assert_eq!(names, ["Water", "Fuel", "Books", "Hobbies"]);
}

/// Each currency adds up apart, and one with nothing planned still has its free money.
#[test]
fn totals_are_per_currency() {
    let (home, food) = (CategoryId::new(), CategoryId::new());
    let mut input = gathered(
        TODAY,
        vec![
            rent(home),
            food_budget(400, food),
            goal("Trip", usd(9_000), date(2026, 12, 1), date(2027, 12, 1), 0),
        ],
        &[
            paid_on(home, usd(1_080), date(2026, 11, 5)),
            paid_on(food, usd(150), date(2026, 11, 7)),
        ],
    );
    input.forecast.accounts.push(cash("Euros", eur(70)));
    input.free_money = Some(compute_free_money(&input.forecast).unwrap());
    let nothing = eur(0);
    assert_eq!(
        compute_buckets(&input).unwrap().totals,
        [
            BucketTotals {
                currency: currency("EUR"),
                planned: nothing,
                spent: nothing,
                left: nothing,
                over: nothing,
                free_money: Some(eur(70)),
            },
            BucketTotals {
                currency: currency("USD"),
                planned: usd(1_400),
                spent: usd(1_230),
                left: usd(250),
                over: usd(80),
                free_money: Some(usd(999_750 - 1_000)),
            },
        ],
        "free money also holds the rent due on 5 December"
    );
}

#[test]
fn a_total_too_large_is_refused() {
    let big = |name: &str| one_off(name, usd(i64::MAX), date(2026, 10, 20), CategoryId::new());
    let input = gathered(LAST_OF_OCTOBER, vec![big("One"), big("Two")], &[]);
    assert_eq!(compute_buckets(&input), Err(ForecastError::OutOfRange));
}

/// Another month's day, a past month before its last day, a day to come, and a long budget with
/// no spending given: no number at all rather than a wrong one.
#[test]
fn an_input_for_another_day_or_without_a_periods_spending_is_refused() {
    let refused = Err(ForecastError::IncompleteInput);
    let mut other_month = gathered(TODAY, Vec::new(), &[]);
    other_month.month = month(LAST_OF_OCTOBER);
    assert_eq!(compute_buckets(&other_month), refused);
    for day in [date(2026, 10, 30), date(2026, 11, 9), date(2026, 12, 31)] {
        assert_eq!(
            compute_buckets(&gathered(day, Vec::new(), &[])),
            refused,
            "{day}"
        );
    }
    let mut no_spending = gathered(
        TODAY,
        vec![quarterly(date(2026, 9, 1), CategoryId::new())],
        &[],
    );
    no_spending.months = None;
    assert_eq!(compute_buckets(&no_spending), refused);
    let mut no_record = gathered(LAST_OF_OCTOBER, Vec::new(), &[]);
    no_record.months = None;
    assert_eq!(compute_buckets(&no_record), refused);
}

#[test]
fn json_shape_is_stable() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![food_budget(300, food)],
        &[paid_on(food, usd(150), date(2026, 11, 7))],
    );
    let bucket = &answer.buckets[0];
    let money = |minor: i64| serde_json::json!({"minor_units": minor, "currency": "USD"});
    assert_eq!(
        serde_json::to_value(bucket).unwrap(),
        serde_json::json!({
            "item": bucket.item,
            "name": "Groceries",
            "tier": "flexible",
            "kind": "budget",
            "category": food,
            "effective_from": null,
            "planned": money(300),
            "spent": money(150),
            "left": money(150),
            "over": money(0),
            "covered_in": money(0),
            "covered_out": money(0),
            "covered_by_emergency_fund": money(0),
            "uncovered": money(0),
            "covers": [],
            "payments": [],
            "period": null,
            "pace": {"elapsed_permille": 333, "spent_permille": 500, "ahead": true},
        })
    );
}
