//! A month's buckets, worked by hand from the dates and amounts here.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::{Date, date};

use super::{
    budget, cash, currency, eur, every, fixed_fund, goal, household, hypothetical, inflow, monthly,
    one_off, paid_on, usd,
};
use crate::forecast::{
    AccountInput, Blocker, Bucket, BucketKind, BucketPeriod, BucketTotals, Buckets, BucketsInput,
    CategorySpent, Caution, EmergencyFundBucket, ForecastError, ForecastInput, ForecastStatus,
    ItemInput, MonthsInput, MonthsRecord, Pace, RefundsUndo, SpentTransaction, compute_buckets,
    compute_free_money, long_budgets, record_months,
};
use crate::ids::CategoryId;
use crate::money::Currency;
use crate::plan::{
    CalendarMonth, IntervalUnit, MonthSpan, PlanSchedule, PlanSpending, PlanTier, SettlementKind,
};

mod agreement;
mod bills;
mod blockers;
mod closed_months;
mod shared_category;

const TODAY: Date = date(2026, 11, 10);
const LAST_OF_OCTOBER: Date = date(2026, 10, 31);

fn month(of: Date) -> CalendarMonth {
    CalendarMonth::of(of).unwrap()
}

/// What `rows` spent from `from` through `through`.
fn spent_in(rows: &[SpentTransaction], from: Date, through: Date) -> Vec<CategorySpent> {
    let mut spent: BTreeMap<(CategoryId, Currency), i64> = BTreeMap::new();
    for row in rows
        .iter()
        .filter(|row| (from..=through).contains(&row.posted_on))
    {
        *spent.entry((row.category, row.currency)).or_default() += row.spent_minor;
    }
    spent
        .into_iter()
        .map(|((category, currency), spent_minor)| CategorySpent {
            category,
            currency,
            spent_minor,
        })
        .collect()
}

/// `rows` posted by `day`.
fn posted_by(rows: &[SpentTransaction], day: Date) -> Vec<SpentTransaction> {
    let posted = rows.iter().filter(|row| row.posted_on <= day);
    posted.copied().collect()
}

/// The record of the months `from` to `through`, of the plan and household in `forecast`.
fn recorded(
    from: CalendarMonth,
    through: CalendarMonth,
    forecast: &ForecastInput,
    rows: &[SpentTransaction],
) -> MonthsRecord {
    record_months(MonthsInput {
        today: TODAY,
        from,
        through,
        items: forecast.items.clone(),
        spent_transactions: rows.to_vec(),
        refunds: RefundsUndo::ItsMonth,
        this_month: Some(ForecastInput {
            as_of: TODAY,
            category_spent: spent_in(rows, TODAY.first_of_month(), TODAY),
            spent_transactions: posted_by(rows, TODAY),
            ..forecast.clone()
        }),
    })
    .unwrap()
}

/// What `items` and `rows` give the buckets of `as_of`'s month, gathered as the ledger does.
fn gathered(as_of: Date, items: Vec<ItemInput>, rows: &[SpentTransaction]) -> BucketsInput {
    let forecast = ForecastInput {
        today: TODAY,
        as_of,
        category_spent: spent_in(rows, as_of.first_of_month(), as_of),
        spent_transactions: posted_by(rows, as_of),
        items,
        ..household()
    };
    let asked = month(as_of);
    let first = long_budgets(&forecast.items, asked)
        .unwrap()
        .iter()
        .map(|long| month(long.period.from))
        .chain((asked < month(TODAY)).then_some(asked))
        .min();
    BucketsInput {
        month: asked,
        months: first.map(|first| recorded(first, asked, &forecast, rows)),
        free_money: (as_of == TODAY).then(|| compute_free_money(&forecast).unwrap()),
        forecast,
        closed_since: BTreeSet::new(),
    }
}

fn on(as_of: Date, items: Vec<ItemInput>, rows: &[SpentTransaction]) -> Buckets {
    compute_buckets(&gathered(as_of, items, rows)).unwrap()
}

fn this_month(items: Vec<ItemInput>, rows: &[SpentTransaction]) -> Buckets {
    on(TODAY, items, rows)
}

fn named<'a>(answer: &'a Buckets, name: &str) -> &'a Bucket {
    answer
        .buckets
        .iter()
        .find(|bucket| bucket.name == name)
        .unwrap()
}

/// Planned, spent, left and over.
fn figures(answer: &Buckets, name: &str) -> [i64; 4] {
    let bucket = named(answer, name);
    [bucket.planned, bucket.spent, bucket.left, bucket.over].map(|money| money.minor_units)
}

/// A rent whose first month is November, so no older one takes its payment.
fn rent(category: CategoryId) -> ItemInput {
    rent_from(date(2026, 11, 5), category)
}

fn rent_from(anchor_on: Date, category: CategoryId) -> ItemInput {
    monthly("Rent", usd(1_000), anchor_on, category)
}

fn food_budget(minor: i64, category: CategoryId) -> ItemInput {
    budget(monthly("Groceries", usd(minor), date(2026, 1, 1), category))
}

fn quarterly(anchor_on: Date, category: CategoryId) -> ItemInput {
    budget(ItemInput {
        schedule: every(3, IntervalUnit::Months, anchor_on),
        ..monthly("Clothes", usd(300), anchor_on, category)
    })
}

#[test]
fn a_bills_spent_is_its_payment() {
    let home = CategoryId::new();
    let answer = this_month(
        vec![rent(home)],
        &[paid_on(home, usd(1_080), date(2026, 11, 5))],
    );
    assert_eq!(figures(&answer, "Rent"), [1_000, 1_080, 0, 80]);
    let bucket = named(&answer, "Rent");
    assert_eq!(bucket.kind, BucketKind::Bill);
    assert_eq!(bucket.tier, PlanTier::MustPay);
    assert_eq!((bucket.period, bucket.pace), (None, None));
}

#[test]
fn a_bill_paid_less_is_a_saving() {
    let home = CategoryId::new();
    let answer = this_month(
        vec![rent(home)],
        &[paid_on(home, usd(950), date(2026, 11, 5))],
    );
    assert_eq!(figures(&answer, "Rent"), [1_000, 950, 0, 0]);
}

/// Due on the 5th and unpaid, or due on the 25th: both still need their amount.
#[test]
fn an_unpaid_bill_is_left() {
    let home = CategoryId::new();
    let answer = this_month(
        vec![
            rent(home),
            one_off("Roof", usd(70), date(2026, 11, 25), CategoryId::new()),
        ],
        &[],
    );
    assert_eq!(figures(&answer, "Rent"), [1_000, 0, 1_000, 0]);
    assert_eq!(figures(&answer, "Roof"), [70, 0, 70, 0]);
    assert_eq!(named(&answer, "Roof").kind, BucketKind::OneOff);
}

/// A weekly bill of 100 on the 2nd, 9th, 16th, 23rd and 30th: 108 and 95 paid the first two. The
/// saving on one doesn't hide the excess on the other, nor the three still to pay.
#[test]
fn a_bills_occurrences_are_counted_apart() {
    let home = CategoryId::new();
    let mut cleaner = monthly("Cleaner", usd(100), date(2026, 11, 2), home);
    cleaner.schedule = every(1, IntervalUnit::Weeks, date(2026, 11, 2));
    let answer = this_month(
        vec![cleaner],
        &[
            paid_on(home, usd(108), date(2026, 11, 2)),
            paid_on(home, usd(95), date(2026, 11, 9)),
        ],
    );
    assert_eq!(figures(&answer, "Cleaner"), [500, 203, 300, 8]);
}

#[test]
fn a_skipped_bill_needs_nothing() {
    let home = CategoryId::new();
    let mut skipped = rent(home);
    skipped
        .settled
        .insert(month(TODAY), SettlementKind::Skipped);
    let answer = this_month(vec![skipped], &[]);
    assert_eq!(figures(&answer, "Rent"), [1_000, 0, 0, 0]);
}

/// A person said it was paid, some way no transaction shows.
#[test]
fn a_bill_settled_as_paid_spent_its_amount() {
    let home = CategoryId::new();
    let mut settled = rent(home);
    settled.settled.insert(month(TODAY), SettlementKind::Paid);
    let answer = this_month(vec![settled], &[]);
    assert_eq!(figures(&answer, "Rent"), [1_000, 1_000, 0, 0]);
}

#[test]
fn a_budget_over_shows_its_excess() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![food_budget(400, food)],
        &[paid_on(food, usd(464), date(2026, 11, 7))],
    );
    assert_eq!(figures(&answer, "Groceries"), [400, 464, 0, 64]);
    assert_eq!(named(&answer, "Groceries").kind, BucketKind::Budget);
}

/// The month gave back more than it spent: nothing was spent, and no more than the plan is left.
#[test]
fn a_month_of_refunds_spends_nothing() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![food_budget(400, food)],
        &[paid_on(food, usd(-50), date(2026, 11, 7))],
    );
    assert_eq!(figures(&answer, "Groceries"), [400, 0, 400, 0]);
}

/// 350 spent on plans of 100 on the 1st and 200 on the 5th, given in the other order.
#[test]
fn two_budgets_in_one_category_give_the_excess_to_the_last() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![
            budget(monthly("Later", usd(200), date(2026, 1, 5), food)),
            budget(monthly("Earlier", usd(100), date(2026, 1, 1), food)),
        ],
        &[paid_on(food, usd(350), date(2026, 11, 7))],
    );
    assert_eq!(figures(&answer, "Earlier"), [100, 100, 0, 0]);
    assert_eq!(figures(&answer, "Later"), [200, 250, 0, 50]);
}

/// Dated 15 September, so September to November, from the 1st: 40, 60 and 50. August's isn't in
/// it, and October's rent, in the same category, is the rent's.
#[test]
fn a_quarterly_budget_has_its_period_and_no_pace() {
    let shared = CategoryId::new();
    let rows = [
        paid_on(shared, usd(500), date(2026, 8, 20)),
        paid_on(shared, usd(40), date(2026, 9, 5)),
        paid_on(shared, usd(1_000), date(2026, 10, 5)),
        paid_on(shared, usd(60), date(2026, 10, 20)),
        paid_on(shared, usd(50), date(2026, 11, 3)),
    ];
    let items = vec![
        quarterly(date(2026, 9, 15), shared),
        one_off("Rent", usd(1_000), date(2026, 10, 5), shared),
    ];
    let answer = this_month(items.clone(), &rows);
    assert_eq!(figures(&answer, "Clothes"), [300, 150, 150, 0]);
    let clothes = named(&answer, "Clothes");
    assert_eq!(
        clothes.period,
        Some(BucketPeriod {
            from: date(2026, 9, 1),
            until_exclusive: date(2026, 12, 1),
        })
    );
    assert_eq!(clothes.pace, None);

    let october = on(LAST_OF_OCTOBER, items, &rows);
    assert_eq!(
        figures(&october, "Clothes"),
        [300, 100, 200, 0],
        "in October, November had spent nothing yet"
    );
}

/// The month its period starts in, a quarterly budget has left what free money still needs for it,
/// even dated after today.
#[test]
fn a_quarterly_budget_starting_this_month_agrees_with_free_money() {
    let clothes = CategoryId::new();
    let input = gathered(
        TODAY,
        vec![quarterly(date(2026, 11, 20), clothes)],
        &[paid_on(clothes, usd(100), date(2026, 11, 5))],
    );
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(figures(&answer, "Clothes"), [300, 100, 200, 0]);
    let free = input.free_money.unwrap();
    assert_eq!(free.currencies[0].still_need.flexible, usd(200));
}

/// Which budgets have a period of their own, and which months it holds, in November 2026.
#[test]
fn a_long_budgets_period_is_from_its_latest_occurrence_to_the_next() {
    let period = |from: Date, until_exclusive: Date| {
        Some(BucketPeriod {
            from,
            until_exclusive,
        })
    };
    let ended = |on: Date| PlanSchedule::Recurring {
        every: 3,
        unit: IntervalUnit::Months,
        anchor_on: date(2026, 10, 1),
        end_on: Some(on),
    };
    for (name, schedule, expected) in [
        (
            "yearly",
            every(1, IntervalUnit::Years, date(2024, 2, 29)),
            period(date(2026, 2, 1), date(2027, 2, 1)),
        ),
        (
            "two months from a month's end",
            every(2, IntervalUnit::Months, date(2025, 12, 31)),
            period(date(2026, 10, 1), date(2026, 12, 1)),
        ),
        (
            "five weeks",
            every(5, IntervalUnit::Weeks, date(2026, 11, 20)),
            period(date(2026, 11, 1), date(2026, 12, 1)),
        ),
        (
            "ninety days",
            every(90, IntervalUnit::Days, date(2026, 9, 10)),
            period(date(2026, 9, 1), date(2026, 12, 1)),
        ),
        ("four weeks", every(4, IntervalUnit::Weeks, TODAY), None),
        (
            "thirty-one days",
            every(31, IntervalUnit::Days, TODAY),
            None,
        ),
        ("a month", every(1, IntervalUnit::Months, TODAY), None),
        (
            "not started",
            every(3, IntervalUnit::Months, date(2026, 12, 1)),
            None,
        ),
        (
            "ended this month",
            ended(date(2026, 11, 1)),
            period(date(2026, 10, 1), date(2027, 1, 1)),
        ),
        ("ended last month", ended(LAST_OF_OCTOBER), None),
    ] {
        let item = ItemInput {
            schedule,
            ..food_budget(100, CategoryId::new())
        };
        let found = long_budgets(&[item], month(TODAY)).unwrap();
        assert_eq!(found.first().map(|long| long.period), expected, "{name}");
    }
    let bill = ItemInput {
        spending: Some(PlanSpending::Bill),
        ..quarterly(date(2026, 9, 1), CategoryId::new())
    };
    assert_eq!(long_budgets(&[bill], month(TODAY)), Ok(Vec::new()));
}

/// Five Mondays at 100, and a pace over the month.
#[test]
fn a_weekly_budget_has_a_pace() {
    let food = CategoryId::new();
    let mut weekly = food_budget(100, food);
    weekly.schedule = every(1, IntervalUnit::Weeks, date(2026, 11, 2));
    let answer = this_month(vec![weekly], &[paid_on(food, usd(100), date(2026, 11, 7))]);
    assert_eq!(figures(&answer, "Groceries"), [500, 100, 400, 0]);
    let bucket = named(&answer, "Groceries");
    assert_eq!(bucket.period, None);
    assert_eq!(
        bucket.pace,
        Some(Pace {
            elapsed_permille: 333,
            spent_permille: 200,
            ahead: false,
        })
    );
}

/// The 10th of 30 days, 150 of 300 spent.
#[test]
fn pace_is_in_permille() {
    let food = CategoryId::new();
    let answer = this_month(
        vec![food_budget(300, food)],
        &[paid_on(food, usd(150), date(2026, 11, 7))],
    );
    assert_eq!(
        named(&answer, "Groceries").pace,
        Some(Pace {
            elapsed_permille: 333,
            spent_permille: 500,
            ahead: true,
        })
    );
}

/// 2.5 and 3.5 thousandths go to the even one, and a share too large to write is the largest.
#[test]
fn a_pace_rounds_half_even_and_never_overflows() {
    for (planned, minor, expected) in [
        (2_000, 5, 2),
        (2_000, 7, 4),
        (1, 9_000_000_000_000, u32::MAX),
    ] {
        let food = CategoryId::new();
        let answer = this_month(
            vec![food_budget(planned, food)],
            &[paid_on(food, usd(minor), date(2026, 11, 7))],
        );
        let pace = named(&answer, "Groceries").pace.unwrap();
        assert_eq!(pace.spent_permille, expected, "{minor} of {planned}");
    }
}

/// October's rent of the 28th was paid on 3 November: it is October's, and November's is unpaid.
#[test]
fn a_bill_paid_early_next_month_is_paid_in_its_month() {
    let home = CategoryId::new();
    let items = vec![monthly("Rent", usd(1_000), date(2026, 10, 28), home)];
    let rows = [paid_on(home, usd(1_000), date(2026, 11, 3))];
    let october = on(LAST_OF_OCTOBER, items.clone(), &rows);
    assert_eq!(figures(&october, "Rent"), [1_000, 1_000, 0, 0]);
    let november = this_month(items, &rows);
    assert_eq!(figures(&november, "Rent"), [1_000, 0, 1_000, 0]);
}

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

/// Two versions of one budget, raised and made essential from November: each month has one
/// bucket, with its own month's values.
#[test]
fn a_month_reads_the_version_in_force() {
    let food = CategoryId::new();
    let first = ItemInput {
        in_force: MonthSpan {
            from: None,
            until: Some(month(TODAY)),
        },
        ..food_budget(300, food)
    };
    let raised = ItemInput {
        amount: usd(350),
        tier: Some(PlanTier::Essentials),
        in_force: MonthSpan {
            from: Some(month(TODAY)),
            until: None,
        },
        ..first.clone()
    };
    for (as_of, planned, tier, effective_from) in [
        (LAST_OF_OCTOBER, 300, PlanTier::Flexible, None),
        (TODAY, 350, PlanTier::Essentials, Some(month(TODAY))),
    ] {
        let answer = on(as_of, vec![first.clone(), raised.clone()], &[]);
        let [bucket] = answer.buckets.as_slice() else {
            panic!("expected one bucket");
        };
        assert_eq!(bucket.planned, usd(planned));
        assert_eq!(bucket.tier, tier);
        assert_eq!(bucket.effective_from, effective_from);
    }
}

/// A quarterly budget raised from November keeps the period that began in September, at the
/// amount in force in November.
#[test]
fn a_period_older_than_the_values_in_force_is_kept() {
    let clothes = ItemInput {
        in_force: MonthSpan {
            from: Some(month(TODAY)),
            until: None,
        },
        ..quarterly(date(2026, 9, 1), CategoryId::new())
    };
    let answer = this_month(vec![clothes], &[]);
    assert_eq!(figures(&answer, "Clothes"), [300, 0, 300, 0]);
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
            "period": null,
            "pace": {"elapsed_permille": 333, "spent_permille": 500, "ahead": true},
        })
    );
}
