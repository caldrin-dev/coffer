use jiff::Span;
use jiff::civil::{Date, date};

use super::{EarlierSchedule, PlanSchedules, ReplacedSchedules, ScheduleChange};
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
        .map(|&(from, schedule)| asked_in(month(from), starts(&schedule, month(from)), schedule))
        .collect();
    PlanSchedules::new(first, &changes).unwrap()
}

/// A change asked for on the first day of `asked`, from that month.
fn asked_in(asked: CalendarMonth, starts: CalendarMonth, schedule: PlanSchedule) -> ScheduleChange {
    ScheduleChange {
        effective_from: asked,
        starts,
        written_on: asked.first_day(),
        schedule,
    }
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

/// A quarter from October, changed in November and maybe again: the schedule in force until the
/// last change starts is always the quarter itself.
#[test]
fn a_budget_repeats_as_it_did_until_its_last_change_starts() {
    let quarter = quarterly(date(2026, 10, 1));
    let new_year = ("2026-11", monthly(date(2027, 1, 1)));
    let march = ("2026-11", monthly(date(2027, 3, 1)));
    let february = ("2026-12", quarterly(date(2027, 2, 1)));
    for (changes, starts) in [
        (vec![new_year], "2027-01"),
        (vec![march], "2027-03"),
        (vec![new_year, february], "2027-02"),
        (vec![march, new_year], "2027-01"),
    ] {
        let held = budget_changed(quarter, &changes);
        let held: Vec<_> = held
            .timeline()
            .iter()
            .map(|one| (one.span.from, one.schedule))
            .collect();
        let last = changes.last().unwrap().1;
        assert_eq!(held, [(None, quarter), (Some(month(starts)), last)]);
    }
}

/// The 28th waits from December, with an end or without: until then each month shows the end it
/// had, unless the new one takes a date from it or gives one back, and taking the 28th back
/// restores it either way.
#[test]
fn an_end_that_waits_goes_with_what_waits() {
    let rent = monthly(date(2026, 1, 5));
    let october = month("2026-10");
    let ended = ending(rent, date(2026, 6, 30));
    let later = ending(rent, date(2027, 3, 31));
    let june = |schedule| ending(schedule, date(2027, 6, 30));
    let moved = monthly(date(2026, 1, 28));
    for (what, first, then, shown) in [
        ("an end to come", rent, june(moved), rent),
        ("no end", later, moved, later),
        (
            "an end long past",
            rent,
            ending(moved, date(2026, 6, 30)),
            ended,
        ),
        ("months given back", ended, moved, rent),
    ] {
        let held = changed(first, &[("2026-12", then)]);
        assert_eq!(held.in_force(october), shown, "{what}");
        assert_eq!(held.without_waiting(october), first, "{what}");
    }
}

#[test]
fn a_new_schedule_replaces_what_starts_from_its_month_on() {
    let quarter = quarterly(date(2026, 10, 1));
    let monthly_now = monthly(date(2026, 11, 1));
    let february = quarterly(date(2027, 2, 1));
    let held = budget_changed(quarter, &[("2026-11", monthly_now), ("2026-12", february)]);
    let replaced = |first: &str, undone| {
        Some(ReplacedSchedules {
            first: month(first),
            last: month("2027-02"),
            undone,
            first_began_when_asked: first == "2026-11",
        })
    };
    let ending = |schedule| ending(schedule, date(2027, 6, 30));
    for (what, schedule, asked, expected) in [
        ("another", february, "2026-11", replaced("2026-11", false)),
        (
            "the first again",
            quarter,
            "2026-11",
            replaced("2026-11", true),
        ),
        (
            "this month's",
            monthly_now,
            "2026-11",
            replaced("2027-02", true),
        ),
        (
            "this month's with an end",
            ending(monthly_now),
            "2026-11",
            replaced("2027-02", true),
        ),
        (
            "from next month",
            quarter,
            "2026-12",
            replaced("2027-02", false),
        ),
        ("once all have started", quarter, "2027-03", None),
    ] {
        let asked = month(asked);
        let change = asked_in(asked, schedule.first_month_since(asked), schedule);
        assert_eq!(held.replaced_by(&change), expected, "{what}");
    }
}

/// Monthly from January, asked for in November, over a quarter. In January the months it began
/// for stay with it, through a correction for January itself and an end, until something else
/// starts.
#[test]
fn a_schedule_that_began_stays_until_the_next_one_starts() {
    let quarter = quarterly(date(2026, 10, 1));
    let monthly_now = monthly(date(2027, 1, 1));
    let fifth = monthly(date(2027, 1, 5));
    let february = quarterly(date(2027, 2, 1));
    let ending = ending(monthly_now, date(2027, 6, 30));
    for (what, asked, january, starts) in [
        ("another later", vec![february], monthly_now, 3),
        ("one for January itself", vec![fifth], fifth, 2),
        (
            "that, then another later",
            vec![fifth, february],
            monthly_now,
            3,
        ),
        ("that taken back", vec![fifth, monthly_now], monthly_now, 2),
        (
            "an end, then another later",
            vec![ending, february],
            ending,
            3,
        ),
        ("the quarter again", vec![fifth, quarter], quarter, 1),
    ] {
        let mut changes = vec![("2026-11", monthly_now)];
        changes.extend(asked.iter().map(|&schedule| ("2027-01", schedule)));
        let held = budget_changed(quarter, &changes);
        assert_eq!(held.in_force(month("2027-01")), january, "{what}");
        assert_eq!(held.in_force(month("2026-12")), quarter, "{what}");
        assert_eq!(held.timeline().len(), starts, "{what}");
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
fn an_item_falls_from_any_day_up_to_its_last_date() {
    let of_old = monthly(date(2026, 1, 5));
    let ends = |end| {
        changed(
            of_old,
            &[("2026-11", ending(quarterly(date(2026, 11, 20)), end))],
        )
    };
    let replaced_by_none = ending(monthly(date(2026, 11, 20)), date(2026, 11, 10));
    let once = PlanSchedule::OneOff {
        on: date(2026, 11, 3),
    };
    let last = date(2027, 2, 20);
    for (schedules, last, what) in [
        (ends(last), last, "a new rhythm that ends on its last date"),
        (
            ends(date(2027, 5, 19)),
            last,
            "one that ends before the next",
        ),
        (
            changed(of_old, &[("2026-11", replaced_by_none)]),
            date(2026, 10, 5),
            "the old rhythm, when the new one has no date",
        ),
        (PlanSchedules::always(once), date(2026, 11, 3), "a one-off"),
    ] {
        let after = last.tomorrow().unwrap();
        assert!(
            schedules.falls_from(date(2026, 1, 1)),
            "{what}: long before"
        );
        assert!(schedules.falls_from(last), "{what}: on its last date");
        assert!(!schedules.falls_from(after), "{what}: the day after");
    }
    let endless = changed(of_old, &[("2026-11", quarterly(date(2026, 11, 20)))]);
    assert!(endless.falls_from(date(2100, 1, 1)), "without an end");
}

#[test]
fn only_a_recurring_schedule_changes_by_month() {
    let once = PlanSchedule::OneOff {
        on: date(2026, 11, 3),
    };
    for (first, then) in [(once, once), (monthly(date(2026, 1, 5)), once)] {
        let change = asked_in(month("2026-10"), month("2026-10"), then);
        assert_eq!(
            PlanSchedules::new(first, &[change]),
            Err(PlanError::ScheduleChangeNeedsRecurring)
        );
    }
}
