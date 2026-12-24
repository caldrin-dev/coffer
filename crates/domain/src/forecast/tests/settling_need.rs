//! R9a: settling a bill must never make a household hold more. Each case is worked by hand from
//! the dates and amounts here, with the need before and after. Then random households built to
//! crowd one category, where a payment fits more than one bill and a budget has room to lose.

use jiff::ToSpan;
use jiff::civil::{Date, date};
use proptest::prelude::{Just, Strategy, any, prop_assert, prop_oneof};
use proptest::{collection, proptest};

use super::bills_paid::taken_this_month;
use super::{
    budget, every, fixed_fund, household, monthly, one_off, paid_on, run_as_given, spent, stored,
    usd, usd_totals,
};
use crate::forecast::{
    Caution, CoverInput, ForecastInput, ItemInput, LineSource, SpentTransaction,
};
use crate::ids::{CategoryId, CoverId};
use crate::plan::{
    CalendarMonth, CoverSource, EmergencyFundTarget, EmergencyFunds, IntervalUnit, PlanSchedule,
    PlanTier, SettlementKind,
};

fn month(text: &str) -> CalendarMonth {
    text.parse().unwrap()
}

fn need(input: &ForecastInput) -> i64 {
    usd_totals(&run_as_given(input)).cash_needed.minor_units
}

/// The same household with nothing settled.
fn unsettled(input: &ForecastInput) -> ForecastInput {
    let mut clear = input.clone();
    for item in &mut clear.items {
        item.settled.clear();
    }
    clear
}

/// As of 15 November with a month's window, to 15 December. History starts on 1 November, so 5
/// October is before anything anyone can see.
fn from_november(home: CategoryId, upkeep: i64) -> ForecastInput {
    let mut rent = monthly("Rent", usd(1_000), date(2026, 1, 5), home);
    rent.settled.insert(month("2026-10"), SettlementKind::Paid);
    ForecastInput {
        items: vec![
            rent,
            budget(monthly("Upkeep", usd(upkeep), date(2026, 11, 20), home)),
        ],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        earliest_transaction: Some(date(2026, 11, 1)),
        ..household()
    }
}

/// As of 5 November, the day a monthly rent falls due, with a budget of 1,000 beside it. The
/// window ends on 5 December, so the rent counts once.
fn on_rent_day(home: CategoryId, spent_minor: i64, rows: Vec<SpentTransaction>) -> ForecastInput {
    let mut rent = monthly("Rent", usd(1_000), date(2026, 1, 5), home);
    rent.settled.insert(month("2026-10"), SettlementKind::Paid);
    ForecastInput {
        today: date(2026, 11, 5),
        as_of: date(2026, 11, 5),
        items: vec![
            rent,
            budget(monthly("Upkeep", usd(1_000), date(2026, 11, 20), home)),
        ],
        category_spent: vec![spent(home, spent_minor)],
        spent_transactions: rows,
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        ..household()
    }
}

/// The input proptest found, without what doesn't matter to it. As of 28 February 2027 to 28 March,
/// history starting on 8 February, so January is before it, and January settled as paid. A daily
/// bill and a daily budget: 55 of each in the window's reach, 1 February to 27 March, of which the
/// bill counts 27 unpaid in February, the 28th, and 27 in March, 55 × 1,000. The budget's 55 less
/// the 1 spent is 54. January owed nothing to begin with, so settling it changes nothing.
#[test]
fn settling_a_month_before_the_history_keeps_the_need_at_the_end_of_february() {
    let home = CategoryId::new();
    let daily = every(1, IntervalUnit::Days, date(2026, 11, 15));
    let mut bill = stored("Bill", usd(1_000), daily);
    bill.category = Some(home);
    bill.settled.insert(month("2027-01"), SettlementKind::Paid);
    let mut allowance = stored("Allowance", usd(1), daily);
    allowance.category = Some(home);
    let input = ForecastInput {
        today: date(2027, 2, 28),
        as_of: date(2027, 2, 28),
        horizon_months: 1,
        emergency_funds: EmergencyFunds::new(),
        accounts: Vec::new(),
        items: vec![bill, budget(allowance)],
        category_spent: vec![spent(home, 1)],
        earliest_transaction: Some(date(2027, 2, 8)),
        ..household()
    };
    assert_eq!(need(&unsettled(&input)), 55_054);
    assert_eq!(need(&input), 55_054);
}

/// October's rent, before the history, owed nothing, so settling it saves nothing and may take
/// nothing either. 5 November 1,000, 5 December 1,000, the budget's 500 less the 300 spent: 2,200.
#[test]
fn a_bill_settled_before_the_history_charges_no_budget() {
    let home = CategoryId::new();
    let input = ForecastInput {
        category_spent: vec![spent(home, 300)],
        spent_transactions: vec![paid_on(home, usd(300), date(2026, 11, 14))],
        ..from_november(home, 500)
    };
    assert_eq!(need(&unsettled(&input)), 2_200);
    assert_eq!(need(&input), 2_200);
}

/// 950 might be November's rent or the budget's spending, and is left to the budget, which needs
/// 50 more. A rent settled before the history doesn't take it: the need stays at 1,000 + 1,000 +
/// 50, and November's still says what might have paid it.
#[test]
fn a_bill_settled_before_the_history_takes_no_payment() {
    let home = CategoryId::new();
    let input = ForecastInput {
        category_spent: vec![spent(home, 950)],
        spent_transactions: vec![paid_on(home, usd(950), date(2026, 11, 6))],
        ..from_november(home, 1_000)
    };
    assert_eq!(need(&unsettled(&input)), 2_050);
    assert_eq!(need(&input), 2_050);
    let settled = run_as_given(&input);
    assert!(
        settled
            .cautions
            .iter()
            .any(|caution| matches!(caution, Caution::BillPaymentUnclear { .. })),
        "the payment still points at November's rent"
    );
}

/// Unsettled, the 1,000 pays October and today's rent counts: 1,000, and the budget's 1,000 less
/// the 500 of spending left, 1,500. §10.8: settled, the payment goes on to today's rent, which then
/// needs nothing, so settling saved 1,000 and October's charge, which no transaction fits, may take
/// all 500 of the budget's spending: the budget's 1,000.
#[test]
fn a_payment_moving_to_todays_bill_pays_it() {
    let home = CategoryId::new();
    let input = on_rent_day(
        home,
        1_500,
        vec![
            paid_on(home, usd(500), date(2026, 11, 4)),
            paid_on(home, usd(1_000), date(2026, 11, 5)),
        ],
    );
    assert_eq!(need(&unsettled(&input)), 1_500);
    assert_eq!(need(&input), 1_000);
}

/// As above, with 950 more that can't be told from the budget's spending: unsettled, the rent's
/// 1,000 and the budget's 1,000 less 950, 1,050. §10.8: settled, the 1,000 pays today's rent, which
/// needs nothing, and the 950 fits October, so it is October's and no budget's: the budget's 1,000.
#[test]
fn a_payment_moving_to_todays_bill_takes_what_fits_october_off_the_budget() {
    let home = CategoryId::new();
    let input = on_rent_day(
        home,
        1_950,
        vec![
            paid_on(home, usd(1_000), date(2026, 11, 1)),
            paid_on(home, usd(950), date(2026, 11, 2)),
        ],
    );
    assert_eq!(need(&unsettled(&input)), 1_050);
    assert_eq!(need(&input), 1_000);
}

/// 110 is the exact amount of a bill on the 3rd, and fits one of 100 on the 5th too, in tolerance.
/// Before: it pays the 3rd, the 5th owes 100, and the 105 left of 215 clears the budget. Settle the
/// 3rd and it pays the 5th, saving 100, but the settled 110 may only cost the budget that 100: the
/// need stays at 100.
#[test]
fn a_settled_bill_costs_a_budget_no_more_than_settling_saved() {
    let home = CategoryId::new();
    let mut larger = one_off("Larger", usd(110), date(2026, 11, 3), home);
    larger
        .settled
        .insert(month("2026-11"), SettlementKind::Paid);
    let input = ForecastInput {
        items: vec![
            larger,
            one_off("Smaller", usd(100), date(2026, 11, 5), home),
            budget(monthly("Upkeep", usd(105), date(2026, 11, 20), home)),
        ],
        category_spent: vec![spent(home, 215)],
        spent_transactions: vec![paid_on(home, usd(110), date(2026, 11, 6))],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        ..household()
    };
    assert_eq!(need(&unsettled(&input)), 100);
    assert_eq!(need(&input), 100);
}

/// All of a charge that fits a settled bill is no budget's. Rent of 2,000, charged 2,100, and a
/// budget of 500: unsettled the charge pays the rent and the budget needs all 500, and settling
/// the rent, which says the same, changes nothing.
#[test]
fn a_settled_bill_keeps_all_of_a_charge_that_fits_off_the_budget() {
    let home = CategoryId::new();
    let mut rent = one_off("Rent", usd(2_000), date(2026, 11, 5), home);
    rent.settled.insert(month("2026-11"), SettlementKind::Paid);
    let input = ForecastInput {
        items: vec![
            rent,
            budget(monthly("Upkeep", usd(500), date(2026, 11, 20), home)),
        ],
        category_spent: vec![spent(home, 2_100)],
        spent_transactions: vec![paid_on(home, usd(2_100), date(2026, 11, 5))],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        ..household()
    };
    assert_eq!(need(&unsettled(&input)), 500);
    assert_eq!(need(&input), 500);
}

/// The floor reads from what the budget could use, not all the pool held. 1,100 is the exact amount
/// of a bill on the 3rd and fits one of 1,000 on the 5th, and is more than the budget of 1,050
/// plans for November, so it is a bill's either way. Unsettled: it pays the 3rd, the 5th owes
/// 1,000, and the 1,100 left of 2,200 clears the budget: 1,000. Settle the 3rd: it pays the 5th,
/// saving 1,000, and the 3rd's 1,100, which nothing else fits, is charged, leaving the pool at 0.
/// The floor is the 1,050 the budget used less that 1,000, so the budget needs 1,000 and the need
/// stays at 1,000; the 1,100 the pool held would have left 950.
#[test]
fn the_floor_keeps_only_what_the_budget_could_use() {
    let home = CategoryId::new();
    let mut larger = one_off("Larger", usd(1_100), date(2026, 11, 3), home);
    larger
        .settled
        .insert(month("2026-11"), SettlementKind::Paid);
    let input = ForecastInput {
        items: vec![
            larger,
            one_off("Smaller", usd(1_000), date(2026, 11, 5), home),
            budget(monthly("Upkeep", usd(1_050), date(2026, 11, 20), home)),
        ],
        category_spent: vec![spent(home, 2_200)],
        spent_transactions: vec![
            paid_on(home, usd(1_100), date(2026, 11, 3)),
            paid_on(home, usd(600), date(2026, 11, 8)),
            paid_on(home, usd(500), date(2026, 11, 9)),
        ],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        ..household()
    };
    assert_eq!(need(&unsettled(&input)), 1_000);
    assert_eq!(need(&input), 1_000);
}

/// A cover of `minor` made on `on`, for its month.
fn covered(from: &ItemInput, to: &ItemInput, minor: i64, on: Date) -> CoverInput {
    let id = |item: &ItemInput| match item.source {
        LineSource::PlannedItem { id } => id,
        LineSource::Hypothetical { .. } => panic!("a stored item"),
    };
    CoverInput {
        id: CoverId::new(),
        month: CalendarMonth::of(on).unwrap(),
        on,
        from: CoverSource::Bucket(id(from)),
        to: id(to),
        amount: usd(minor),
    }
}

/// The household behind the committed seed, by hand. A course of 1,000 on 5 November that nothing
/// paid, and an upkeep budget of 500 with 900 spent, whose 400 over the course covered. The two
/// plan 1,500 and 900 of it is spent, so 600 is needed, all of it the course's. Settled as paid, the
/// course was paid with its 1,000, so it keeps all 900 off the budget, as it does with no cover,
/// and the budget still has its 900. The need rises by 300, less than the 400 the course lent and
/// is now over by. No spending lowers the budget, so there is no note.
#[test]
fn a_settled_bill_that_lent_keeps_all_it_was_paid_with_off_the_budget() {
    let input = a_course_that_lent();
    assert_eq!(need(&unsettled(&input)), 600);
    assert_eq!(need(&input), 900);
    assert!(run_as_given(&input).settled_budgets.is_empty(), "no budget");
}

/// A report reads today's month from the bills and budgets alone, and the settled course takes
/// there what it takes in the forecast and the buckets: all 900.
#[test]
fn a_report_takes_of_a_settled_bill_that_lent_what_the_forecast_does() {
    let input = a_course_that_lent();
    let report = ForecastInput::to_match_bills(
        input.as_of,
        input.items.clone(),
        input.category_spent.clone(),
        input.spent_transactions.clone(),
        input.earliest_transaction,
        input.covers.clone(),
    );
    let taken = taken_this_month(&input);
    assert_eq!(taken.len(), 1, "one category");
    assert_eq!(taken[0].amount, usd(900));
    assert_eq!(taken_this_month(&report), taken);
}

fn a_course_that_lent() -> ForecastInput {
    let home = CategoryId::new();
    let mut course = one_off("Course", usd(1_000), date(2026, 11, 5), home);
    course.tier = Some(PlanTier::Flexible);
    course
        .settled
        .insert(month("2026-11"), SettlementKind::Paid);
    let mut upkeep = budget(monthly("Upkeep", usd(500), date(2026, 11, 20), home));
    upkeep.tier = Some(PlanTier::Flexible);
    let cover = covered(&course, &upkeep, 400, date(2026, 11, 14));
    ForecastInput {
        items: vec![course, upkeep],
        category_spent: vec![spent(home, 900)],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        covers: vec![cover],
        ..household()
    }
}

/// The second committed seed, by hand. Lessons of 1,000 on 10, 17 and 24 November, a one-off of
/// 1,000 on the 9th, and hobbies of 100 that covered 50 for the lessons. The 1,000 of the 3rd pays
/// the 9th and the 1,050 of the 9th the first lesson, 50 over, which the cover absorbs: two lessons
/// and the 50 of hobbies left, 2,050. Skip the one-off and the 1,000 pays the first lesson, which
/// is no longer over. The 50 aren't owed to the lessons for that: two of 1,000 are still to pay,
/// and the need stays at 2,050.
#[test]
fn a_bill_needs_no_more_than_its_unpaid_occurrences_whatever_it_was_given() {
    let (school, fun) = (CategoryId::new(), CategoryId::new());
    let mut once = one_off("Once", usd(1_000), date(2026, 11, 9), school);
    once.settled
        .insert(month("2026-11"), SettlementKind::Skipped);
    let weekly = PlanSchedule::Recurring {
        every: 1,
        unit: IntervalUnit::Weeks,
        anchor_on: date(2026, 11, 10),
        end_on: Some(date(2026, 11, 24)),
    };
    let mut lessons = stored("Lessons", usd(1_000), weekly);
    lessons.category = Some(school);
    lessons.tier = Some(PlanTier::Flexible);
    let mut hobbies = budget(monthly("Hobbies", usd(100), date(2026, 11, 20), fun));
    hobbies.tier = Some(PlanTier::Flexible);
    let cover = covered(&hobbies, &lessons, 50, date(2026, 11, 14));
    let input = ForecastInput {
        items: vec![once, lessons, hobbies],
        category_spent: vec![spent(school, 2_050)],
        spent_transactions: vec![
            paid_on(school, usd(1_000), date(2026, 11, 3)),
            paid_on(school, usd(1_050), date(2026, 11, 9)),
        ],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        covers: vec![cover],
        ..household()
    };
    assert_eq!(need(&unsettled(&input)), 2_050);
    assert_eq!(need(&input), 2_050);
}

/// The third committed seed, by hand. As of 28 February 2027 to 28 March: Lessons of 950 on the
/// 28th, February's settled as paid, an upkeep budget of 1,000 in their category and a hobbies
/// budget of 300 in another, with 3,100 spent in the first. With no cover the need is 1,600
/// settled or not. Hobbies covering 200 for upkeep lowers it to 1,400 unsettled, but to 1,450
/// settled: the settled bill may have taken what upkeep was given. It errs towards holding more,
/// by no more than the 200 given.
#[test]
fn a_budget_given_money_beside_a_settled_bill_may_need_more_of_it() {
    let (school, fun) = (CategoryId::new(), CategoryId::new());
    let mut lessons = monthly("Lessons", usd(950), date(2026, 10, 29), school);
    lessons
        .settled
        .insert(month("2027-02"), SettlementKind::Paid);
    let mut upkeep = budget(monthly("Upkeep", usd(1_000), date(2026, 10, 1), school));
    upkeep.tier = Some(PlanTier::Flexible);
    let hobbies = budget(monthly("Hobbies", usd(300), date(2026, 10, 1), fun));
    let cover = covered(&hobbies, &upkeep, 200, date(2027, 2, 28));
    let mut input = ForecastInput {
        today: date(2027, 2, 28),
        as_of: date(2027, 2, 28),
        items: vec![lessons, upkeep, hobbies],
        category_spent: vec![spent(school, 3_100)],
        spent_transactions: vec![
            paid_on(school, usd(1_000), date(2027, 2, 27)),
            paid_on(school, usd(950), date(2027, 2, 28)),
            paid_on(school, usd(950), date(2027, 2, 28)),
        ],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        ..household()
    };
    assert_eq!(need(&unsettled(&input)), 1_600);
    assert_eq!(need(&input), 1_600);
    input.covers = vec![cover];
    assert_eq!(need(&unsettled(&input)), 1_400);
    assert_eq!(need(&input), 1_450);
}

/// The sixth committed seed, by hand. As of 15 November to 15 December: rent of 1,000 on the 7th,
/// October's settled as paid, and an upkeep budget of 0 in its category. November spent 1,000 on
/// the 15th and `loose` more that no transaction shows.
fn an_october_rent_settled(loose: i64) -> ForecastInput {
    let home = CategoryId::new();
    let mut rent = monthly("Rent", usd(1_000), date(2026, 10, 7), home);
    rent.tier = Some(PlanTier::Flexible);
    rent.settled.insert(month("2026-10"), SettlementKind::Paid);
    let mut upkeep = budget(monthly("Upkeep", usd(0), date(2026, 10, 1), home));
    upkeep.tier = Some(PlanTier::Flexible);
    ForecastInput {
        items: vec![rent, upkeep],
        category_spent: vec![spent(home, 1_000 + loose)],
        spent_transactions: vec![paid_on(home, usd(1_000), date(2026, 11, 15))],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        ..household()
    }
}

/// The same, with November's rent covering 1,000 for upkeep.
fn an_october_rent_settled_beside_a_covered_budget(loose: i64) -> ForecastInput {
    let mut input = an_october_rent_settled(loose);
    let cover = covered(&input.items[0], &input.items[1], 1_000, date(2026, 11, 14));
    input.covers = vec![cover];
    input
}

/// Unsettled, the 1,000 pays October's rent. November's lent all it planned, so December's 1,000
/// is needed, and upkeep's 1,000 less the loose spending: 1,999 with 1 loose, 1,600 with 400.
/// Settled, the 1,000 pays November's rent, and October's may have been paid with the loose
/// spending, so upkeep needs all it was given: 2,000. It errs towards holding more, by no more
/// than the 1,000 given.
#[test]
fn a_budget_given_money_beside_a_bill_settled_last_month_may_need_more_of_it() {
    for (loose, before) in [(1, 1_999), (400, 1_600)] {
        let input = an_october_rent_settled_beside_a_covered_budget(loose);
        assert_eq!(need(&unsettled(&input)), before, "nothing settled");
        assert_eq!(need(&input), 2_000, "October settled as paid");
    }
}

/// With no cover the 1,000 pays November's rent once October's is settled, and only December's is
/// left: 2,000 falls to 1,000.
#[test]
fn a_bill_settled_last_month_never_raises_the_need_without_covers() {
    for loose in [1, 400] {
        let input = an_october_rent_settled(loose);
        assert_eq!(need(&unsettled(&input)), 2_000, "nothing settled");
        assert_eq!(need(&input), 1_000, "October settled as paid");
    }
}

/// What the properties below let the need rise by for last month's bill: the 1,000 upkeep was
/// given, and the 1,000 November's rent lent, which the payment pays once October is marked paid.
/// Nothing when October was skipped or is before the history, when upkeep is in another category,
/// or when no cover moved anything.
#[test]
fn a_bill_settled_last_month_allows_only_what_budgets_beside_it_were_given() {
    let allowed = |input: &ForecastInput| {
        let allowed = super::properties::settling_allowance(input);
        allowed.get(&usd(0).currency).copied().unwrap_or_default()
    };
    let input = an_october_rent_settled_beside_a_covered_budget(1);
    assert_eq!(allowed(&input), 2_000, "settled as paid");
    assert_eq!(allowed(&an_october_rent_settled(1)), 0, "no cover");

    let mut skipped = input.clone();
    skipped.items[0]
        .settled
        .insert(month("2026-10"), SettlementKind::Skipped);
    assert_eq!(allowed(&skipped), 0, "skipped");

    let mut before_history = input.clone();
    before_history.earliest_transaction = Some(date(2026, 10, 8));
    assert_eq!(allowed(&before_history), 0, "before the history");

    let mut elsewhere = input;
    elsewhere.items[1].category = Some(CategoryId::new());
    assert_eq!(allowed(&elsewhere), 0, "another category");
}

/// Marking the bills of `input` paid takes its need from `before` to `after`, a rise the limit of
/// the properties below allows.
#[track_caller]
fn assert_allowed_rise(input: &ForecastInput, (before, after): (i64, i64), case: &str) {
    assert_eq!(need(&unsettled(input)), before, "{case}: nothing settled");
    assert_eq!(need(input), after, "{case}: marked paid");
    let allowed = super::properties::settling_allowance(input);
    let allowed = allowed.get(&usd(0).currency).copied().unwrap_or_default();
    assert!(i128::from(after - before) <= allowed, "{case}: the limit");
}

/// As of 15 November to 15 December: rent of 1,000 on the 7th, October's marked paid, with 2,000
/// spent in its category, 1,000 of them in one payment on the 15th. November's rent lent its 1,000
/// to a hobbies budget of 1,000 in another category. `beside` is whether the rent's category has
/// an upkeep budget of 1,000.
fn a_november_rent_that_lent(beside: bool) -> ForecastInput {
    let mut input = an_october_rent_settled(1_000);
    input.items[1].amount = usd(1_000);
    if !beside {
        input.items.truncate(1);
    }
    let fun = CategoryId::new();
    let mut hobbies = budget(monthly("Hobbies", usd(1_000), date(2026, 10, 1), fun));
    hobbies.tier = Some(PlanTier::Flexible);
    let cover = covered(&input.items[0], &hobbies, 1_000, date(2026, 11, 14));
    input.covers = vec![cover];
    input.items.push(hobbies);
    input
}

/// Unsettled, the payment pays October's rent and the other 1,000 are upkeep's. With October
/// marked paid it pays November's, which needed nothing already, and October's may have been paid
/// with the other 1,000, so upkeep needs its 1,000 again.
#[test]
fn a_bill_settled_last_month_may_send_its_payment_to_one_that_lent() {
    let input = a_november_rent_that_lent(true);
    assert_allowed_rise(&input, (5_000, 6_000), "lent by November's rent");
}

/// With no budget in the rent's category nothing there can need more, so the limit stays 0.
#[test]
fn a_bill_that_lent_with_no_budget_beside_it_allows_no_rise() {
    let input = a_november_rent_that_lent(false);
    assert_eq!(need(&input), need(&unsettled(&input)));
    let allowed = super::properties::settling_allowance(&input);
    assert!(allowed.values().all(|&most| most == 0), "nothing beside it");
}

/// As of 15 November: a course of 1,000 on the 14th, `settled`, an outing of 1,000 on the 15th and
/// an upkeep budget of 420, in one category with 1,420 spent, 1,000 of them in one payment on the
/// 15th. The outing's 1,000 went to hobbies, which plans 300 and spent 1,300.
fn an_outing_that_lent(settled: SettlementKind) -> ForecastInput {
    let (home, fun) = (CategoryId::new(), CategoryId::new());
    let mut course = one_off("Course", usd(1_000), date(2026, 11, 14), home);
    course.settled.insert(month("2026-11"), settled);
    let mut items = vec![
        course,
        one_off("Outing", usd(1_000), date(2026, 11, 15), home),
        budget(monthly("Upkeep", usd(420), date(2026, 11, 20), home)),
        budget(monthly("Hobbies", usd(300), date(2026, 11, 20), fun)),
    ];
    for item in &mut items {
        item.tier = Some(PlanTier::Flexible);
    }
    ForecastInput {
        covers: vec![covered(&items[1], &items[3], 1_000, date(2026, 11, 15))],
        items,
        category_spent: vec![spent(home, 1_420), spent(fun, 1_300)],
        spent_transactions: vec![paid_on(home, usd(1_000), date(2026, 11, 15))],
        horizon_months: 1,
        emergency_funds: fixed_fund(usd(0)),
        ..household()
    }
}

/// Unsettled, the payment pays the course, the outing lent all it planned and the other 420 are
/// upkeep's: nothing is needed. With the course marked paid the payment pays the outing, and the
/// course may have been paid with the 420, so upkeep needs its 420. Skipped, it took nothing.
#[test]
fn a_bill_settled_this_month_may_send_its_payment_to_one_that_lent() {
    let paid = an_outing_that_lent(SettlementKind::Paid);
    assert_allowed_rise(&paid, (0, 420), "lent by the outing");

    let skipped = an_outing_that_lent(SettlementKind::Skipped);
    assert_eq!(need(&skipped), 0, "skipped");
    let allowed = super::properties::settling_allowance(&skipped);
    assert!(
        allowed.values().all(|&most| most == 0),
        "skipped allows nothing"
    );
}

/// Dates where a month's length matters, an ordinary one, and a bill's own day.
fn crowded_as_of() -> impl Strategy<Value = Date> {
    prop_oneof![
        Just(date(2027, 2, 28)),
        Just(date(2028, 2, 29)),
        Just(date(2027, 1, 31)),
        Just(date(2027, 3, 1)),
        Just(date(2027, 3, 31)),
        Just(date(2026, 11, 5)),
        Just(date(2026, 11, 15)),
    ]
}

/// Amounts within tolerance of each other, so that a payment fits several.
fn crowded_amount() -> impl Strategy<Value = i64> {
    prop_oneof![Just(1_000), Just(950), Just(1_050), 900..1_100_i64]
}

/// Nearby dates, with February's short month in reach of a bill due on the 29th to the 31st.
fn crowded_schedule(as_of: Date) -> impl Strategy<Value = PlanSchedule> {
    let near = move |back: i32| as_of.checked_sub(back.days()).unwrap();
    prop_oneof![
        (0..70).prop_map(move |back| every(1, IntervalUnit::Months, near(back))),
        (0..21).prop_map(move |back| every(1, IntervalUnit::Weeks, near(back))),
        (-10..70).prop_map(move |back| PlanSchedule::OneOff { on: near(back) }),
        (29..=31_i8).prop_map(|day| every(1, IntervalUnit::Months, date(2026, 10, day))),
    ]
}

fn crowded_household() -> impl Strategy<Value = ForecastInput> {
    let home = CategoryId::new();
    crowded_as_of().prop_flat_map(move |as_of| {
        let bills = collection::vec(
            (
                crowded_amount(),
                crowded_schedule(as_of),
                0_i32..3,
                any::<bool>(),
            ),
            1..5,
        );
        let budgets = collection::vec((0_i64..2_500, 1_i8..=28), 0..3);
        let payments = collection::vec((crowded_amount(), 0_i32..45, 0_u8..8), 0..7);
        let history = prop_oneof![
            Just(date(2020, 1, 1)),
            (0_i32..50).prop_map(move |back| as_of.checked_sub(back.days()).unwrap()),
        ];
        (
            bills,
            budgets,
            payments,
            history,
            0_i64..6_000,
            1_u8..3,
            prop_oneof![
                Just(EmergencyFunds::new()),
                Just(fixed_fund(usd(0))),
                (1_u8..4).prop_map(|months| EmergencyFunds::from([(
                    usd(0).currency,
                    EmergencyFundTarget::MonthsOfOutflows { months },
                )])),
            ],
        )
            .prop_map(
                move |(bills, budgets, payments, history, spent_minor, horizon_months, funds)| {
                    let this_month = CalendarMonth::of(as_of).unwrap();
                    let last_month =
                        CalendarMonth::of(as_of.first_of_month().checked_sub(1.days()).unwrap())
                            .unwrap();
                    let mut items = Vec::new();
                    for (amount, schedule, which, paid) in bills {
                        let mut bill = stored("Bill", usd(amount), schedule);
                        bill.category = Some(home);
                        let kind = if paid {
                            SettlementKind::Paid
                        } else {
                            SettlementKind::Skipped
                        };
                        if which != 1 {
                            bill.settled.insert(last_month, kind);
                        }
                        if which != 0 {
                            bill.settled.insert(this_month, kind);
                        }
                        items.push(bill);
                    }
                    for (amount, day) in budgets {
                        let anchor = date(2026, 10, day);
                        items.push(budget(monthly("Upkeep", usd(amount), anchor, home)));
                    }
                    let rows = payments
                        .into_iter()
                        .map(|(amount, back, kind)| {
                            let on = as_of.checked_sub(back.days()).unwrap();
                            let mut row = paid_on(home, usd(amount), on);
                            if kind == 0 {
                                row.spent_minor = -row.spent_minor;
                            }
                            row.possible_duplicate = kind == 1;
                            row
                        })
                        .collect();
                    ForecastInput {
                        today: as_of,
                        as_of,
                        horizon_months,
                        emergency_funds: funds,
                        items,
                        category_spent: vec![spent(home, spent_minor)],
                        spent_transactions: rows,
                        earliest_transaction: Some(history),
                        ..household()
                    }
                },
            )
    })
}

proptest! {
    /// The general property draws a household like this too rarely: a settled bill beside a
    /// budget with spending, a payment that fits two bills, and history starting late.
    #[test]
    fn settling_never_raises_the_need_in_a_crowded_category(input in crowded_household()) {
        prop_assert!(
            need(&input) <= need(&unsettled(&input)),
            "settling raised the need"
        );
    }

    /// With covers between its bills and budgets, and from a goal, settling may raise the need by
    /// what they took from settled bills, and from unsettled ones that a payment pays once another
    /// is marked paid, and gave the budgets sharing a category with a settled one at most. Without
    /// such covers it still never rises.
    #[test]
    fn settling_raises_the_need_by_no_more_than_its_covers_allow(
        crowded in crowded_household(),
        picks in super::properties::cover_picks(),
    ) {
        let mut input = crowded;
        let day = |offset: i32| input.as_of.checked_add(offset.days()).unwrap();
        let trip = super::goal("Trip", usd(100_000), day(-100), day(100), 0);
        for item in &mut input.items {
            item.tier = Some(crate::plan::PlanTier::Flexible);
        }
        input.items.push(trip);
        input.covers = super::properties::covers_of(&picks, &input.items, input.as_of);
        let allowed = super::properties::settling_allowance(&input);
        let allowed = allowed.get(&usd(0).currency).copied().unwrap_or_default();
        prop_assert!(
            i128::from(need(&input)) <= i128::from(need(&unsettled(&input))) + allowed,
            "settling raised the need by more than its covers allow"
        );
    }
}
