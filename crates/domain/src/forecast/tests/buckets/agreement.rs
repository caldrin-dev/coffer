//! A month's buckets agree with the forecast, free money, the cash projection and plan versus actual.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::{Date, date};
use proptest::{prop_assert_eq, proptest};

use super::super::bills_paid::taken_this_month;
use super::super::properties::input;
use super::super::{currency, every, monthly, paid_on, usd};
use super::{
    LAST_OF_OCTOBER, TODAY, figures, food_budget, gathered, month, named, quarterly, rent_from,
};
use crate::forecast::reduction::{is_stored_budget, pool_key};
use crate::forecast::{
    BucketKind, BucketsInput, Caution, ForecastInput, ItemInput, LineSource, compute_buckets,
    compute_cash_projection, compute_forecast, compute_free_money, long_budgets,
};
use crate::fx::RateBook;
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::Currency;
use crate::plan::{
    IntervalUnit, PlanDirection, PlanSchedules, PlanValues, PlanVersion, PlanVersions,
    ScheduleChange,
};
use crate::plan_report::{MonthActual, MonthPaid, PlanReportInput, ReportItem, plan_vs_actual};
use crate::transactions::CategoryKind;

/// Rent of 1,000 paid and 300 of food, in one category: the budget spent 300 in both.
#[test]
fn buckets_and_plan_vs_actual_agree_on_a_shared_category() {
    let shared = CategoryId::new();
    let items = vec![
        rent_from(date(2026, 10, 5), shared),
        food_budget(400, shared),
    ];
    let rows = [
        paid_on(shared, usd(1_000), date(2026, 10, 5)),
        paid_on(shared, usd(300), date(2026, 10, 12)),
    ];
    let input = gathered(LAST_OF_OCTOBER, items.clone(), &rows);
    let answer = compute_buckets(&input).unwrap();
    assert_eq!(figures(&answer, "Rent"), [1_000, 1_000, 0, 0]);
    assert_eq!(figures(&answer, "Groceries"), [400, 300, 100, 0]);

    let report = plan_vs_actual(&PlanReportInput {
        from: input.month,
        months: 1,
        average_months: 1,
        today: TODAY,
        items: items.iter().map(reported).collect(),
        actuals: vec![MonthActual {
            month: input.month,
            category: shared,
            kind: CategoryKind::Expense,
            currency: currency("USD"),
            net_minor: -1_300,
            left_out_minor: 0,
            possible_duplicate_minor: 0,
            possible_duplicate_lowering_minor: 0,
        }],
        bills_paid: input
            .months
            .unwrap()
            .taken_by_bills()
            .unwrap()
            .into_iter()
            .map(|taken| MonthPaid {
                month: taken.month,
                category: taken.category,
                currency: taken.amount.currency,
                paid_minor: taken.amount.minor_units,
            })
            .collect(),
        uncategorized: Vec::new(),
        not_household: Vec::new(),
        moved: Vec::new(),
        cross_currency_links: Vec::new(),
        rates: RateBook::default(),
    })
    .unwrap();
    let [rollover] = report.rollovers.as_slice() else {
        panic!("expected one rollover");
    };
    let groceries = named(&answer, "Groceries");
    assert_eq!(
        (rollover.budgeted, rollover.spent, rollover.rollover),
        (groceries.planned, groceries.spent, groceries.left)
    );
}

fn reported(item: &ItemInput) -> ReportItem {
    let LineSource::PlannedItem { id } = item.source else {
        panic!("a stored item");
    };
    ReportItem {
        id,
        name: item.name.clone(),
        versions: PlanVersions::new(vec![version(
            1,
            "2026-01",
            PlanValues {
                amount: item.amount,
                direction: item.direction,
                category: item.category.unwrap(),
                spending: item.spending,
                tier: item.tier,
            },
        )])
        .unwrap(),
        schedules: PlanSchedules::always(item.schedule),
        active: true,
        goal_spent: Vec::new(),
        settled: BTreeMap::new(),
    }
}

/// One household on 10 November, holding 1,000,000, asked four ways. In one category: rent of 1,000
/// on the 5th, paid on time in October and on 30 October for November; internet of 200 on the 8th,
/// from November, paid that day; groceries of 400 a month, 120 spent in October and 50 in November.
/// In another: clothes of 300 from October to December, 120 spent in October and 30 in November.
#[test]
fn every_answer_agrees_on_one_household() {
    let (home, wardrobe) = (CategoryId::new(), CategoryId::new());
    let items = vec![
        rent_from(date(2026, 10, 5), home),
        monthly("Internet", usd(200), date(2026, 11, 8), home),
        food_budget(400, home),
        quarterly(date(2026, 10, 1), wardrobe),
    ];
    let rows = [
        paid_on(home, usd(1_000), date(2026, 10, 5)),
        paid_on(home, usd(120), date(2026, 10, 12)),
        paid_on(wardrobe, usd(120), date(2026, 10, 12)),
        paid_on(home, usd(1_000), date(2026, 10, 30)),
        paid_on(wardrobe, usd(30), date(2026, 11, 4)),
        paid_on(home, usd(50), date(2026, 11, 6)),
        paid_on(home, usd(200), date(2026, 11, 8)),
    ];

    let october = compute_buckets(&gathered(LAST_OF_OCTOBER, items.clone(), &rows)).unwrap();
    assert_eq!(figures(&october, "Rent"), [1_000, 1_000, 0, 0]);
    assert_eq!(
        figures(&october, "Groceries"),
        [400, 120, 280, 0],
        "November's rent, paid in October, is on no budget"
    );

    let input = gathered(TODAY, items, &rows);
    let november = compute_buckets(&input).unwrap();
    assert_eq!(figures(&november, "Rent"), [1_000, 1_000, 0, 0]);
    assert_eq!(figures(&november, "Internet"), [200, 200, 0, 0]);
    assert_eq!(figures(&november, "Groceries"), [400, 50, 350, 0]);
    assert_eq!(
        figures(&november, "Clothes"),
        [300, 150, 150, 0],
        "October's 120 count in its period"
    );

    // Free money sees only this month of a longer budget, and no November date of the clothes'.
    let free = &input.free_money.as_ref().unwrap().currencies[0];
    let need = free.still_need;
    let this_month = need.must_pay_this_month.minor_units
        + need.essentials.minor_units
        + need.flexible.minor_units;
    assert_eq!(this_month, 350, "what the groceries have left");
    let clothes_left = named(&november, "Clothes").left.minor_units;
    assert_eq!(
        november.totals[0].left.minor_units - clothes_left,
        this_month
    );
    // December's rent on the 5th and internet on the 8th are within 30 days.
    assert_eq!(need.must_pay_coming, usd(1_200));
    assert_eq!(free.free_money, Some(usd(1_000_000 - 350 - 1_200)));
    assert_eq!(november.totals[0].free_money, free.free_money);

    let forecast = compute_forecast(&input.forecast).unwrap();
    let projection = compute_cash_projection(&input.forecast).unwrap();
    let line = |on| {
        let day = projection.currencies[0]
            .days
            .iter()
            .find(|day| day.on == on);
        day.unwrap().projected
    };
    let month_end = |of| {
        let bucket = forecast.months.iter().find(|bucket| bucket.month == of);
        bucket.unwrap().lines[0].projected_cash
    };
    assert_eq!(line(TODAY), usd(1_000_000 - 350));
    assert_eq!(line(date(2026, 11, 30)), usd(999_650));
    assert_eq!(month_end(month(TODAY)), usd(999_650));
    // December's rent, internet and groceries: 1,000, 200 and 400.
    assert_eq!(line(date(2026, 12, 31)), usd(998_050));
    assert_eq!(month_end(month(date(2026, 12, 1))), usd(998_050));
}

/// Asked on 10 November: rent of 1,000 on the 5th, paid in October and November, due on the 28th
/// from December; clothes of 300 a quarter from October, 120 spent, made 100 a month from 1 January.
/// No answer moves a date of a month gone by, and none misses the new ones.
#[test]
fn every_answer_agrees_across_a_change_of_schedule() {
    let (home, wardrobe) = (CategoryId::new(), CategoryId::new());
    let rent = rent_from(date(2026, 10, 5), home);
    let rent_days = changed(&rent, date(2026, 10, 28), "2026-12", "2026-12");
    let clothes = quarterly(date(2026, 10, 1), wardrobe);
    let clothes_days = changed(&clothes, date(2027, 1, 1), "2026-11", "2027-01");
    let mut items = by_schedule(&rent, &rent_days);
    items.extend(by_schedule(&clothes, &clothes_days));
    items.last_mut().unwrap().amount = usd(100);
    let rows = [
        paid_on(home, usd(1_000), date(2026, 10, 5)),
        paid_on(wardrobe, usd(120), date(2026, 10, 12)),
        paid_on(home, usd(1_000), date(2026, 11, 5)),
    ];

    let october = compute_buckets(&gathered(LAST_OF_OCTOBER, items.clone(), &rows)).unwrap();
    let input = gathered(TODAY, items, &rows);
    let november = compute_buckets(&input).unwrap();
    for answer in [&october, &november] {
        assert_eq!(figures(answer, "Rent"), [1_000, 1_000, 0, 0]);
        assert_eq!(figures(answer, "Clothes"), [300, 120, 180, 0]);
    }

    let free = &input.free_money.as_ref().unwrap().currencies[0];
    assert_eq!(free.still_need.must_pay_this_month, usd(0));
    assert_eq!(
        free.still_need.must_pay_coming,
        usd(0),
        "28 December is more than 30 days away"
    );
    let forecast = compute_forecast(&input.forecast).unwrap();
    let projection = compute_cash_projection(&input.forecast).unwrap();
    for (on, spent) in [
        (date(2026, 12, 5), 0),
        (date(2026, 12, 28), 1_000),
        (date(2027, 1, 1), 1_100),
        (date(2027, 1, 28), 2_100),
    ] {
        let mut days = projection.currencies[0].days.iter();
        let day = days.find(|day| day.on == on).unwrap();
        assert_eq!(day.projected, usd(1_000_000 - spent), "{on}");
    }
    let december = month(date(2026, 12, 1));
    let of_december = forecast.months.iter().find(|one| one.month == december);
    assert_eq!(of_december.unwrap().lines[0].projected_cash, usd(999_000));

    let clothes = made_100_from("2027-01", in_report(&clothes, clothes_days));
    assert_eq!(
        planned_since_october(4, in_report(&rent, rent_days)),
        [
            ("2026-10".to_owned(), 1_000),
            ("2026-11".to_owned(), 1_000),
            ("2026-12".to_owned(), 1_000),
            ("2027-01".to_owned(), 1_000)
        ]
    );
    assert_eq!(
        planned_since_october(4, clothes),
        [("2026-10".to_owned(), 300), ("2027-01".to_owned(), 100)]
    );
}

/// Asked on 10 November, two budgets of 300 a quarter from October. Clothes, 350 spent, become 100
/// a month from 1 December, so their quarter ends with November and keeps its 300. Travel becomes
/// 100 a month from 1 March, so it has another 300 in January first.
#[test]
fn every_answer_agrees_on_a_quarter_cut_short_and_one_that_repeats() {
    let (wardrobe, away) = (CategoryId::new(), CategoryId::new());
    let clothes = quarterly(date(2026, 10, 1), wardrobe);
    let clothes_days = changed(&clothes, date(2026, 12, 1), "2026-11", "2026-12");
    let travel = ItemInput {
        name: "Travel".to_owned(),
        ..quarterly(date(2026, 10, 1), away)
    };
    let travel_days = changed(&travel, date(2027, 3, 1), "2026-11", "2027-03");
    let mut items = Vec::new();
    for (item, days) in [(&clothes, &clothes_days), (&travel, &travel_days)] {
        items.extend(by_schedule(item, days));
        items.last_mut().unwrap().amount = usd(100);
    }
    let rows = [
        paid_on(wardrobe, usd(200), date(2026, 10, 12)),
        paid_on(wardrobe, usd(150), date(2026, 11, 5)),
    ];

    let periods = |of: &str| -> Vec<(i64, Date, Date)> {
        let long = long_budgets(&items, of.parse().unwrap()).unwrap();
        let of_each = long.iter().map(|one| {
            let period = one.period;
            (one.amount.minor_units, period.from, period.until_exclusive)
        });
        of_each.collect()
    };
    let october = date(2026, 10, 1);
    let new_year = date(2027, 1, 1);
    let both = [(300, october, date(2026, 12, 1)), (300, october, new_year)];
    assert_eq!(periods("2026-10"), both);
    assert_eq!(periods("2026-11"), both);
    assert_eq!(periods("2026-12"), [(300, october, new_year)]);
    assert_eq!(periods("2027-02"), [(300, new_year, date(2027, 3, 1))]);
    assert_eq!(periods("2027-03"), []);

    let october = compute_buckets(&gathered(LAST_OF_OCTOBER, items.clone(), &rows)).unwrap();
    assert_eq!(figures(&october, "Clothes"), [300, 200, 100, 0]);
    let input = gathered(TODAY, items, &rows);
    let november = compute_buckets(&input).unwrap();
    assert_eq!(figures(&november, "Clothes"), [300, 350, 0, 50]);
    assert_eq!(figures(&november, "Travel"), [300, 0, 300, 0]);

    let projection = compute_cash_projection(&input.forecast).unwrap();
    for (on, planned) in [
        (date(2026, 11, 30), 0),
        (date(2026, 12, 1), 100),
        (new_year, 500),
        (date(2027, 2, 1), 600),
    ] {
        let mut days = projection.currencies[0].days.iter();
        let day = days.find(|day| day.on == on).unwrap();
        assert_eq!(day.projected, usd(1_000_000 - planned), "{on}");
    }

    let months = |planned: &[(&str, i64)]| -> Vec<(String, i64)> {
        let planned = planned.iter();
        planned.map(|&(of, minor)| (of.to_owned(), minor)).collect()
    };
    assert_eq!(
        planned_since_october(
            4,
            made_100_from("2026-12", in_report(&clothes, clothes_days))
        ),
        months(&[("2026-10", 300), ("2026-12", 100), ("2027-01", 100)])
    );
    assert_eq!(
        planned_since_october(6, made_100_from("2027-03", in_report(&travel, travel_days))),
        months(&[("2026-10", 300), ("2027-01", 300), ("2027-03", 100)])
    );
}

/// `item` with an amount of 100 from the month `from`.
fn made_100_from(from: &str, item: ReportItem) -> ReportItem {
    let first = *item.versions.in_force(month(LAST_OF_OCTOBER));
    let then = PlanValues {
        amount: usd(100),
        ..first
    };
    ReportItem {
        versions: PlanVersions::new(vec![version(1, "2026-01", first), version(2, from, then)])
            .unwrap(),
        ..item
    }
}

/// What the report plans for `item` in each of `months` months since October, but for those with
/// nothing.
fn planned_since_october(months: u8, item: ReportItem) -> Vec<(String, i64)> {
    let report = plan_vs_actual(&PlanReportInput {
        from: month(LAST_OF_OCTOBER),
        months,
        average_months: 1,
        today: TODAY,
        items: vec![item],
        actuals: Vec::new(),
        bills_paid: Vec::new(),
        uncategorized: Vec::new(),
        not_household: Vec::new(),
        moved: Vec::new(),
        cross_currency_links: Vec::new(),
        rates: RateBook::default(),
    })
    .unwrap();
    let rows = report.rows.iter();
    rows.map(|row| (row.month.to_string(), row.planned.minor_units))
        .filter(|(_, planned)| *planned != 0)
        .collect()
}

/// The schedules of `item` once it is made monthly from `anchor_on`: asked for from `asked`, it
/// starts in `starts`.
fn changed(item: &ItemInput, anchor_on: Date, asked: &str, starts: &str) -> PlanSchedules {
    let change = ScheduleChange {
        effective_from: asked.parse().unwrap(),
        starts: starts.parse().unwrap(),
        written_on: format!("{asked}-01").parse().unwrap(),
        schedule: every(1, IntervalUnit::Months, anchor_on),
    };
    PlanSchedules::new(item.schedule, &[change]).unwrap()
}

/// `item` as a forecast is given it: one input for each of its schedules.
fn by_schedule(item: &ItemInput, schedules: &PlanSchedules) -> Vec<ItemInput> {
    let spans = schedules.timeline().iter();
    spans
        .map(|one| ItemInput {
            schedule: one.schedule,
            in_force: one.span,
            earlier: one.span.from.and_then(|from| schedules.before(from)),
            rescheduled_in: one.span.until,
            ..item.clone()
        })
        .collect()
}

fn in_report(item: &ItemInput, schedules: PlanSchedules) -> ReportItem {
    ReportItem {
        schedules,
        ..reported(item)
    }
}

fn version(seq: u32, from: &str, values: PlanValues) -> PlanVersion {
    PlanVersion {
        seq,
        effective_from: from.parse().unwrap(),
        written_on: date(2026, 1, 1),
        values,
    }
}

proptest! {
    /// What the buckets have left, with last month's unpaid bills, is what free money says the
    /// plan still needs this month, and goals hold back the same. Each budget purchase is on one
    /// budget. Budgets with a period of their own are left out: free money only sees this month.
    #[test]
    fn it_agrees_with_free_money(generated in input()) {
        let in_month = month(generated.as_of);
        let long: BTreeSet<PlannedItemId> = long_budgets(&generated.items, in_month)
            .unwrap()
            .iter()
            .map(|long| long.item)
            .collect();
        let mut forecast = ForecastInput { today: generated.as_of, ..generated };
        forecast.items.retain(|item| {
            matches!(item.source, LineSource::PlannedItem { id } if !long.contains(&id))
        });
        let free = compute_free_money(&forecast).unwrap();
        let answer = compute_buckets(&BucketsInput {
            month: in_month,
            months: None,
            free_money: Some(free.clone()),
            forecast: forecast.clone(),
            closed_since: BTreeSet::new(),
        })
        .unwrap();

        prop_assert_eq!(answer.status, free.status);
        for row in &free.currencies {
            let last_month: i64 = free
                .cautions
                .iter()
                .filter_map(|caution| match caution {
                    Caution::BillUnpaidLastMonth { amount, .. } => Some(*amount),
                    _ => None,
                })
                .filter(|amount| amount.currency == row.currency)
                .map(|amount| amount.minor_units)
                .sum();
            let totals = answer
                .totals
                .iter()
                .find(|totals| totals.currency == row.currency)
                .unwrap();
            let need = row.still_need;
            prop_assert_eq!(
                totals.left.minor_units + last_month,
                need.must_pay_this_month.minor_units
                    + need.essentials.minor_units
                    + need.flexible.minor_units
            );
            prop_assert_eq!(totals.free_money, row.free_money);
            let set_aside: i64 = answer
                .goals
                .iter()
                .map(|goal| goal.set_aside)
                .filter(|money| money.currency == row.currency)
                .map(|money| money.minor_units)
                .sum();
            prop_assert_eq!(set_aside, row.set_aside.minor_units);
        }

        let mut pools: BTreeMap<(CategoryId, Currency), i64> = BTreeMap::new();
        for row in &forecast.category_spent {
            *pools.entry((row.category, row.currency)).or_default() += row.spent_minor;
        }
        for row in &taken_this_month(&forecast) {
            *pools.entry((row.category, row.amount.currency)).or_default() -=
                row.amount.minor_units;
        }
        for (&key, &pool) in &pools {
            let budgeted = forecast.items.iter().any(|item| {
                pool_key(item) == Some(key)
                    && is_stored_budget(item)
                    && !item.occurrences_in(in_month).is_empty()
            });
            let spent: i64 = answer
                .buckets
                .iter()
                .filter(|bucket| bucket.kind == BucketKind::Budget)
                .filter(|bucket| (bucket.category, bucket.spent.currency) == key)
                .map(|bucket| bucket.spent.minor_units)
                .sum();
            prop_assert_eq!(spent, if budgeted { pool.max(0) } else { 0 });
        }
        let outflows = forecast.items.iter().filter(|item| {
            item.direction == PlanDirection::Outflow && !item.occurrences_in(in_month).is_empty()
        });
        prop_assert_eq!(answer.buckets.len(), outflows.count());
    }
}
