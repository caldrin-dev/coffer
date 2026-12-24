use jiff::Span;
use jiff::civil::{Date, date};

use super::{EarlierSchedule, PlanSchedules, ScheduleChange};
use crate::plan::{CalendarMonth, IntervalUnit, PlanError, PlanSchedule};

fn month(text: &str) -> CalendarMonth {
    text.parse().unwrap()
}

fn every(every: u16, unit: IntervalUnit, anchor_on: Date) -> PlanSchedule {
    PlanSchedule::Recurring {
        every,
        unit,
        anchor_on,
        end_on: None,
    }
}

fn monthly(anchor_on: Date) -> PlanSchedule {
    every(1, IntervalUnit::Months, anchor_on)
}

fn quarterly(anchor_on: Date) -> PlanSchedule {
    every(3, IntervalUnit::Months, anchor_on)
}

fn ending(schedule: PlanSchedule, end: Date) -> PlanSchedule {
    let PlanSchedule::Recurring {
        every,
        unit,
        anchor_on,
        ..
    } = schedule
    else {
        panic!("a recurring schedule");
    };
    PlanSchedule::Recurring {
        every,
        unit,
        anchor_on,
        end_on: Some(end),
    }
}

fn changed(first: PlanSchedule, changes: &[(&str, PlanSchedule)]) -> PlanSchedules {
    let changes: Vec<ScheduleChange> = changes
        .iter()
        .map(|&(from, schedule)| ScheduleChange {
            effective_from: month(from),
            schedule,
        })
        .collect();
    PlanSchedules::new(first, &changes).unwrap()
}

/// How many dates the item has in each month from June to December 2026.
fn dates_from_june(schedules: &PlanSchedules) -> Vec<usize> {
    (6..=12)
        .map(|of| {
            let of = CalendarMonth::of(date(2026, of, 1)).unwrap();
            schedules.occurrences_in(of).len()
        })
        .collect()
}

#[test]
fn a_month_reads_the_schedule_in_force_in_it() {
    let rent = changed(
        monthly(date(2026, 1, 5)),
        &[("2026-10", monthly(date(2026, 1, 28)))],
    );
    assert_eq!(rent.occurrences_in(month("2026-09")), [date(2026, 9, 5)]);
    assert_eq!(rent.occurrences_in(month("2026-10")), [date(2026, 10, 28)]);
    assert_eq!(
        rent.occurrences_in(month("2025-12")),
        [],
        "before its first date"
    );
}

#[test]
fn the_last_of_two_changes_in_one_month_holds_and_replaces_one_pending() {
    let rent = changed(
        monthly(date(2026, 1, 5)),
        &[
            ("2026-11", monthly(date(2026, 1, 10))),
            ("2026-10", monthly(date(2026, 1, 20))),
            ("2026-10", monthly(date(2026, 1, 28))),
        ],
    );
    assert_eq!(rent.timeline().len(), 2, "neither of the others ever holds");
    assert_eq!(rent.occurrences_in(month("2026-10")), [date(2026, 10, 28)]);
    assert_eq!(rent.occurrences_in(month("2026-11")), [date(2026, 11, 28)]);
}

#[test]
fn a_change_undone_leaves_no_trace() {
    let first = monthly(date(2026, 1, 5));
    let undone = changed(
        first,
        &[("2026-10", monthly(date(2026, 1, 28))), ("2026-10", first)],
    );
    assert_eq!(undone, PlanSchedules::always(first));
    assert_eq!(undone.before(month("2026-10")), None);
}

/// A gym cancelled in June and ended in October owes nothing since June, and resuming it in
/// November brings none of those months back.
#[test]
fn an_end_day_reaches_back_and_only_takes_dates_away() {
    let gym = monthly(date(2026, 1, 5));
    let cancelled = ending(gym, date(2026, 6, 30));
    assert_eq!(
        dates_from_june(&changed(gym, &[("2026-10", cancelled)])),
        [1, 0, 0, 0, 0, 0, 0],
        "ended"
    );
    assert_eq!(
        dates_from_june(&changed(gym, &[("2026-10", cancelled), ("2026-11", gym)])),
        [1, 0, 0, 0, 0, 1, 1],
        "resumed"
    );
    assert_eq!(
        dates_from_june(&changed(gym, &[("2026-10", cancelled), ("2026-10", gym)])),
        [1, 1, 1, 1, 1, 1, 1],
        "ended by mistake and undone the same month"
    );
}

/// Which months from October 2026 to January 2027 an item changed in November recurs over.
#[test]
fn a_long_schedule_runs_from_its_first_date_or_the_period_under_way() {
    let new_year = quarterly(date(2027, 1, 15));
    for (what, first, then, expected) in [
        (
            "a quarter under way",
            quarterly(date(2026, 10, 1)),
            new_year,
            [true, true, true, true],
        ),
        (
            "one that had ended",
            ending(quarterly(date(2026, 10, 1)), date(2026, 10, 31)),
            new_year,
            [true, false, false, true],
        ),
        (
            "monthly until then, its anchor long past",
            monthly(date(2026, 1, 1)),
            quarterly(date(2026, 10, 1)),
            [true, false, false, true],
        ),
        (
            "monthly from then on",
            quarterly(date(2026, 10, 1)),
            monthly(date(2026, 12, 1)),
            [true, false, true, true],
        ),
        (
            "ended in the month of the change",
            quarterly(date(2026, 10, 1)),
            ending(quarterly(date(2026, 10, 1)), date(2026, 11, 30)),
            [true, true, false, false],
        ),
    ] {
        let schedules = changed(first, &[("2026-11", then)]);
        let runs =
            ["2026-10", "2026-11", "2026-12", "2027-01"].map(|of| schedules.runs_in(month(of)));
        assert_eq!(runs, expected, "{what}");
    }
}

#[test]
fn the_last_date_before_a_day_is_the_last_of_those_listed() {
    let units = [
        IntervalUnit::Days,
        IntervalUnit::Weeks,
        IntervalUnit::Months,
        IntervalUnit::Years,
    ];
    let anchor = date(2024, 1, 31);
    let days: Vec<Date> = date(2024, 1, 1)
        .series(Span::new().days(1))
        .take(900)
        .collect();
    for unit in units {
        for apart in [1, 2, 3, 30, 45] {
            let endless = every(apart, unit, anchor);
            for schedule in [endless, ending(endless, date(2025, 2, 28))] {
                for &day in &days {
                    let listed = schedule.occurrences(anchor, day).last().copied();
                    assert_eq!(schedule.last_before(day), listed, "{apart} {unit:?} {day}");
                }
            }
        }
    }
}

#[test]
fn the_dates_before_a_change_are_the_earlier_schedules() {
    let changed_in_november =
        |first| changed(first, &[("2026-11", monthly(date(2026, 1, 15)))]).before(month("2026-12"));
    let earlier = |last_on, less_than_monthly| {
        Some(EarlierSchedule {
            until: month("2026-11"),
            last_on,
            less_than_monthly,
        })
    };
    let quarter = quarterly(date(2026, 1, 1));
    assert_eq!(
        changed_in_november(quarter),
        earlier(Some(date(2026, 10, 1)), true),
        "a quarter under way"
    );
    assert_eq!(
        changed_in_november(ending(quarter, date(2026, 10, 31))),
        earlier(Some(date(2026, 10, 1)), false),
        "a quarterly one that had ended"
    );
    assert_eq!(
        changed_in_november(monthly(date(2026, 1, 31))),
        earlier(Some(date(2026, 10, 31)), false),
        "a monthly one"
    );
    assert_eq!(
        changed_in_november(monthly(date(2026, 12, 1))),
        earlier(None, false),
        "one that never began"
    );
}

#[test]
fn only_a_recurring_schedule_changes_by_month() {
    let once = PlanSchedule::OneOff {
        on: date(2026, 11, 3),
    };
    for (first, then) in [(once, once), (monthly(date(2026, 1, 5)), once)] {
        let change = ScheduleChange {
            effective_from: month("2026-10"),
            schedule: then,
        };
        assert_eq!(
            PlanSchedules::new(first, &[change]),
            Err(PlanError::ScheduleChangeNeedsRecurring)
        );
    }
}
