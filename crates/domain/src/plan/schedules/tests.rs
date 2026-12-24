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

fn changed_as(
    first: PlanSchedule,
    changes: &[(&str, PlanSchedule)],
    starts: impl Fn(&PlanSchedule, CalendarMonth) -> CalendarMonth,
) -> PlanSchedules {
    let changes: Vec<ScheduleChange> = changes
        .iter()
        .map(|&(from, schedule)| ScheduleChange {
            effective_from: month(from),
            starts: starts(&schedule, month(from)),
            schedule,
        })
        .collect();
    PlanSchedules::new(first, &changes).unwrap()
}

/// A bill's, each change starting in the month it is asked for.
fn changed(first: PlanSchedule, changes: &[(&str, PlanSchedule)]) -> PlanSchedules {
    changed_as(first, changes, |_, asked| asked)
}

/// A budget's, each change starting with its first date.
fn budget_changed(first: PlanSchedule, changes: &[(&str, PlanSchedule)]) -> PlanSchedules {
    changed_as(first, changes, PlanSchedule::first_month_since)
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

/// A gym cancelled in June and ended in October owes nothing since June. Whether the months since
/// come back depends on what is said of the end later.
#[test]
fn the_last_word_on_the_end_counts_unless_the_item_starts_anew() {
    let gym = monthly(date(2026, 1, 5));
    let cancelled = ending(gym, date(2026, 6, 30));
    let october = ("2026-10", cancelled);
    let ended = [1, 0, 0, 0, 0, 0, 0];
    let whole = [1, 1, 1, 1, 1, 1, 1];
    let anew = monthly(date(2026, 11, 5));
    let until_november = |schedule| ending(schedule, date(2026, 11, 30));
    for (what, changes, expected) in [
        ("ended", vec![october], ended),
        ("no end after all", vec![october, ("2026-11", gym)], whole),
        (
            "put right the same month",
            vec![october, ("2026-10", gym)],
            whole,
        ),
        (
            "another end",
            vec![october, ("2026-11", until_november(gym))],
            [1, 1, 1, 1, 1, 1, 0],
        ),
        (
            "put right with another day",
            vec![october, ("2026-11", monthly(date(2026, 1, 28)))],
            whole,
        ),
        (
            "moved, then put right",
            vec![
                october,
                (
                    "2026-11",
                    ending(monthly(date(2026, 1, 28)), date(2026, 6, 30)),
                ),
                ("2026-12", monthly(date(2026, 1, 28))),
            ],
            whole,
        ),
        (
            "taken up again",
            vec![october, ("2026-11", anew)],
            [1, 0, 0, 0, 0, 1, 1],
        ),
        (
            "taken up again, then ended",
            vec![
                october,
                ("2026-11", anew),
                ("2026-12", until_november(anew)),
            ],
            [1, 0, 0, 0, 0, 1, 0],
        ),
    ] {
        assert_eq!(dates_from_june(&changed(gym, &changes)), expected, "{what}");
    }
}

/// A quarter from October, changed in November and again in December or the same month: the months
/// each schedule holds from, how many months apart its dates are, and its first date.
#[test]
fn a_period_under_way_runs_to_the_first_date_of_the_last_change() {
    let quarter = quarterly(date(2026, 10, 1));
    let monthly_from = |on| monthly(on);
    let october = date(2026, 10, 1);
    for (what, changes, expected) in [
        (
            "to where it ended anyway",
            vec![("2026-11", monthly_from(date(2027, 1, 1)))],
            vec![(None, 3, october), (Some("2027-01"), 1, date(2027, 1, 1))],
        ),
        (
            "to an earlier month",
            vec![("2026-11", monthly_from(date(2026, 12, 1)))],
            vec![
                (None, 3, october),
                (Some("2026-11"), 2, october),
                (Some("2026-12"), 1, date(2026, 12, 1)),
            ],
        ),
        (
            "to a later month",
            vec![("2026-11", monthly_from(date(2027, 3, 1)))],
            vec![
                (None, 3, october),
                (Some("2026-11"), 5, october),
                (Some("2027-03"), 1, date(2027, 3, 1)),
            ],
        ),
        (
            "changed again before it started",
            vec![
                ("2026-11", monthly_from(date(2027, 1, 1))),
                ("2026-12", quarterly(date(2027, 2, 1))),
            ],
            vec![
                (None, 3, october),
                (Some("2026-12"), 4, october),
                (Some("2027-02"), 3, date(2027, 2, 1)),
            ],
        ),
        (
            "changed again the same month",
            vec![
                ("2026-11", monthly_from(date(2027, 3, 1))),
                ("2026-11", monthly_from(date(2027, 1, 1))),
            ],
            vec![(None, 3, october), (Some("2027-01"), 1, date(2027, 1, 1))],
        ),
    ] {
        let held = budget_changed(quarter, &changes);
        let held: Vec<_> = held
            .timeline()
            .iter()
            .map(|one| match one.schedule {
                PlanSchedule::Recurring {
                    every, anchor_on, ..
                } => (one.span.from, every, anchor_on),
                _ => panic!("a recurring schedule"),
            })
            .collect();
        let expected: Vec<_> = expected
            .into_iter()
            .map(|(from, every, on): (Option<&str>, u16, Date)| (from.map(month), every, on))
            .collect();
        assert_eq!(held, expected, "{what}");
    }
}

/// Which months from October 2026 to January 2027 a budget changed in November recurs over.
#[test]
fn a_budget_goes_on_until_its_new_schedules_first_date() {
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
            [true, true, true, true],
        ),
        (
            "monthly from then on",
            quarterly(date(2026, 10, 1)),
            monthly(date(2026, 12, 1)),
            [true, true, true, true],
        ),
        (
            "ended in the month of the change",
            quarterly(date(2026, 10, 1)),
            ending(quarterly(date(2026, 10, 1)), date(2026, 11, 30)),
            [true, true, false, false],
        ),
    ] {
        let schedules = budget_changed(first, &[("2026-11", then)]);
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
    let earlier = |last_on| {
        Some(EarlierSchedule {
            until: month("2026-11"),
            last_on,
        })
    };
    assert_eq!(
        changed_in_november(quarterly(date(2026, 1, 1))),
        earlier(Some(date(2026, 10, 1))),
        "a quarterly one"
    );
    assert_eq!(
        changed_in_november(monthly(date(2026, 1, 31))),
        earlier(Some(date(2026, 10, 31))),
        "a monthly one"
    );
    assert_eq!(
        changed_in_november(monthly(date(2026, 12, 1))),
        earlier(None),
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
            starts: month("2026-10"),
            schedule: then,
        };
        assert_eq!(
            PlanSchedules::new(first, &[change]),
            Err(PlanError::ScheduleChangeNeedsRecurring)
        );
    }
}
