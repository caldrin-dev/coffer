//! A planned item's schedule by month: a recurring item may take a new one from this month or
//! next, and each month reads the one in force in it, so a new day or rhythm never moves a past
//! month's dates. A one-off and a goal have one schedule for every month.

use jiff::Span;
use jiff::civil::Date;

use super::{CalendarMonth, MonthSpan, PlanError, PlanItemType, PlanSchedule};

/// A schedule a recurring item took after its first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleChange {
    /// The month it was asked for: it replaces whatever was to start from then on.
    pub effective_from: CalendarMonth,
    /// The first month it says the dates of: `effective_from`, but for a budget's, which starts
    /// with its first date ([`PlanSchedule::first_month_since`]).
    pub starts: CalendarMonth,
    /// The day it was asked for.
    pub written_on: Date,
    pub schedule: PlanSchedule,
}

/// A schedule with the months it is in force for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleSpan {
    pub span: MonthSpan,
    pub schedule: PlanSchedule,
}

/// Every schedule an item had: the one it began with, which reads for every month before the
/// first change, and its changes in the order they were written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSchedules {
    /// What the changes leave, by month ([`left_by`]).
    held: Vec<Held>,
    /// By month, each with its end as [`ended`] leaves it, and no two in a row on the same dates.
    timeline: Vec<ScheduleSpan>,
    /// The schedule of each span of `timeline` as it was asked for, with the end it had then.
    asked_for: Vec<PlanSchedule>,
}

impl PlanSchedules {
    /// # Errors
    /// Returns [`PlanError::ScheduleChangeNeedsRecurring`] when a change is on, or to, anything
    /// but a recurring schedule.
    pub fn new(first: PlanSchedule, changes: &[ScheduleChange]) -> Result<Self, PlanError> {
        let recurring = |schedule: &PlanSchedule| schedule.item_type() == PlanItemType::Recurring;
        let may_change = recurring(&first) && changes.iter().all(|one| recurring(&one.schedule));
        if !changes.is_empty() && !may_change {
            return Err(PlanError::ScheduleChangeNeedsRecurring);
        }
        let held = left_by(first, changes);
        let spans = in_force(&held);
        Ok(Self {
            held,
            asked_for: spans.iter().map(|one| one.schedule).collect(),
            timeline: ended(spans),
        })
    }

    /// One schedule for every month.
    #[must_use]
    pub fn always(schedule: PlanSchedule) -> Self {
        Self {
            held: vec![Held {
                began: None,
                schedule,
            }],
            timeline: vec![ScheduleSpan {
                span: MonthSpan::ALWAYS,
                schedule,
            }],
            asked_for: vec![schedule],
        }
    }

    /// Each schedule that is ever in force, by month, with the months it is. One replaced before
    /// it began isn't here, and neither is a change that was undone.
    #[must_use]
    pub fn timeline(&self) -> &[ScheduleSpan] {
        &self.timeline
    }

    /// The schedule that says the dates of `month`.
    #[must_use]
    pub fn in_force(&self, month: CalendarMonth) -> PlanSchedule {
        self.timeline[self.index_in(month)].schedule
    }

    fn index_in(&self, month: CalendarMonth) -> usize {
        let after = self
            .timeline
            .partition_point(|one| one.span.from.is_none_or(|from| from <= month));
        after.saturating_sub(1)
    }

    /// The schedule `month` goes back to when what waits after it is taken back: the one in force,
    /// with the end it had before what waits said another.
    #[must_use]
    pub fn without_waiting(&self, month: CalendarMonth) -> PlanSchedule {
        self.asked_for[self.index_in(month)]
    }

    /// What `change` replaces: every schedule that starts from the month it is asked for on, but for
    /// one it goes on with, and one asked for in an earlier month that begins before it does. `None`
    /// when there is none.
    #[must_use]
    pub fn replaced_by(&self, change: &ScheduleChange) -> Option<ReplacedSchedules> {
        let goes_on = |one: &Held| one.schedule.has_dates_of(&change.schedule);
        let (asked, starts) = (Some(change.effective_from), Some(change.starts));
        let reads = self.held.partition_point(|one| one.from() <= asked);
        let stay = self.held.partition_point(|one| one.stays_with(change));
        let at = if goes_on(&self.held[reads - 1]) {
            stay.max(reads)
        } else if self.held[stay - 1].from() == starts && !goes_on(&self.held[stay - 1]) {
            stay - 1
        } else {
            stay
        };
        let (first, written_on) = self.held.get(at)?.began?;
        Some(ReplacedSchedules {
            first,
            last: self.held.last()?.from()?,
            undone: goes_on(&self.held[at - 1]),
            first_began_when_asked: first.first_day() <= written_on,
        })
    }

    /// The days of `month` the item falls on.
    #[must_use]
    pub fn occurrences_in(&self, month: CalendarMonth) -> Vec<Date> {
        super::occurrences_in(&self.in_force(month), month)
    }

    /// Whether the item falls on `day` or on any later one.
    #[must_use]
    pub fn falls_from(&self, day: Date) -> bool {
        self.timeline.iter().any(|one| {
            let from = one.span.from.map_or(day, |from| day.max(from.first_day()));
            let until = one.span.until.map(CalendarMonth::first_day);
            let after_end = match one.schedule {
                PlanSchedule::Recurring { end_on, .. } => end_on,
                PlanSchedule::OneOff { on } => Some(on),
                PlanSchedule::Goal { .. } => return false,
            };
            let after_end = after_end.map(|end| end.saturating_add(Span::new().days(1)));
            match until.into_iter().chain(after_end).min() {
                Some(until) => !one.schedule.occurrences(from, until).is_empty(),
                // It goes on for ever.
                None => true,
            }
        })
    }

    /// Whether the item recurs over `month`, whether or not a date falls there
    /// ([`PlanSchedule::runs_in`]).
    #[must_use]
    pub fn runs_in(&self, month: CalendarMonth) -> bool {
        self.in_force(month).runs_in(month)
    }

    /// The schedule that waits for a month after `month`, if one does.
    #[must_use]
    pub fn pending_after(&self, month: CalendarMonth) -> Option<PlanSchedule> {
        let last = self.timeline.last()?;
        (last.span.from? > month).then_some(last.schedule)
    }

    /// Whether `schedule` already waits to start in `starts`: a change to it from an earlier month
    /// would say nothing new.
    #[must_use]
    pub fn awaits(&self, schedule: &PlanSchedule, starts: CalendarMonth) -> bool {
        self.timeline
            .iter()
            .any(|one| one.span.from == Some(starts) && one.schedule == *schedule)
    }

    /// What came before the schedule that says the dates of `month`: `None` for the first.
    #[must_use]
    pub fn before(&self, month: CalendarMonth) -> Option<EarlierSchedule> {
        let until = self
            .timeline
            .iter()
            .rev()
            .filter_map(|one| one.span.from)
            .find(|from| *from <= month)?;
        let last_on = self.timeline.iter().rev().find_map(|one| {
            let end = one.span.until.filter(|end| *end <= until)?;
            let from = one.span.from.map_or(Date::MIN, CalendarMonth::first_day);
            let on = one.schedule.last_before(end.first_day())?;
            (on >= from).then_some(on)
        });
        Some(EarlierSchedule { until, last_on })
    }
}

/// The dates an item had before its schedule changed, as far as the months after need them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EarlierSchedule {
    /// The first month of the new schedule: none of its dates before it ever was the item's.
    pub until: CalendarMonth,
    /// The item's last date before that month.
    pub last_on: Option<Date>,
}

/// The schedules a new one replaces ([`PlanSchedules::replaced_by`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplacedSchedules {
    /// The month the first of them starts in.
    pub first: CalendarMonth,
    /// The month the last of them starts in.
    pub last: CalendarMonth,
    /// Whether the new one only goes on with the dates the item had before them.
    pub undone: bool,
    /// Whether the first was asked for in the month it starts in, so that without it the month is
    /// as it began.
    pub first_began_when_asked: bool,
}

/// A schedule the changes written so far leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    /// The month it starts in and the day it was asked for: `None` for the item's first.
    began: Option<(CalendarMonth, Date)>,
    schedule: PlanSchedule,
}

impl Held {
    fn from(&self) -> Option<CalendarMonth> {
        self.began.map(|(from, _)| from)
    }

    /// Whether `change` leaves it: it starts before the month `change` is asked for, or it had
    /// begun by then and was asked for in an earlier month. One asked for in the same month is a
    /// mistake put right.
    fn stays_with(&self, change: &ScheduleChange) -> bool {
        self.began.is_none_or(|(from, written_on)| {
            let had_begun = from.first_day() <= change.written_on;
            let same_month = written_on >= change.written_on.first_of_month();
            from < change.effective_from || (had_begun && !same_month)
        })
    }
}

/// What `changes` leave, by month: each drops what it replaces, and until it starts the one before
/// goes on. One on the same dates as the one before goes on with it, and its end is the item's from
/// then on. One that starts in the month another began in reads for that month, and the other stays
/// here for a later correction to give back.
fn left_by(first: PlanSchedule, changes: &[ScheduleChange]) -> Vec<Held> {
    let mut held = vec![Held {
        began: None,
        schedule: first,
    }];
    for change in changes {
        held.retain(|one| one.stays_with(change));
        match held.last_mut() {
            Some(last) if last.schedule.has_dates_of(&change.schedule) => {
                last.schedule = change.schedule;
            }
            _ => held.push(Held {
                began: Some((change.starts, change.written_on)),
                schedule: change.schedule,
            }),
        }
    }
    held
}

/// The schedules that are ever in force, with the months they are. A change undone leaves no trace.
fn in_force(held: &[Held]) -> Vec<ScheduleSpan> {
    let mut read: Vec<Held> = Vec::with_capacity(held.len());
    for one in held {
        read.pop_if(|last| last.from() == one.from());
        match read.last_mut() {
            Some(last) if last.schedule.has_dates_of(&one.schedule) => last.schedule = one.schedule,
            _ => read.push(*one),
        }
    }
    let starts = read.iter().skip(1).map(Held::from).chain([None]);
    read.iter()
        .zip(starts)
        .map(|(one, until)| ScheduleSpan {
            span: MonthSpan {
                from: one.from(),
                until,
            },
            schedule: one.schedule,
        })
        .collect()
}

/// `spans` with the item's end as last said. When an item ends is one fact about it, not about a
/// schedule, so the last word counts for the months before it too: a past end takes away the dates
/// since, and one put right gives them back. A span neither end takes a date from keeps its own.
/// Only a schedule whose first date is after the end is the item taken up again, and what ended
/// before it stays ended.
fn ended(mut spans: Vec<ScheduleSpan>) -> Vec<ScheduleSpan> {
    let mut later: Option<(Date, Option<Date>)> = None;
    for one in spans.iter_mut().rev() {
        let PlanSchedule::Recurring {
            anchor_on, end_on, ..
        } = &mut one.schedule
        else {
            continue;
        };
        let mut last_word = *end_on;
        if let Some((first_on, said)) = later
            && end_on.is_none_or(|end| first_on <= end)
        {
            last_word = said;
            let until = one.span.until.map_or(Date::MAX, CalendarMonth::first_day);
            let cuts = |end: Option<Date>| end.is_some_and(|end| end < until);
            if cuts(*end_on) || cuts(said) {
                *end_on = said;
            }
        }
        later = Some((*anchor_on, last_word));
    }
    spans
}

#[cfg(test)]
mod tests;
