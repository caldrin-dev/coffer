//! A planned item's schedule by month: a recurring item may take a new one from this month or
//! next, and each month reads the one in force in it, so a new day or rhythm never moves a past
//! month's dates. A one-off and a goal have one schedule for every month.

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
    /// By month, each with its end as [`ended`] leaves it, and no two in a row the same.
    timeline: Vec<ScheduleSpan>,
    /// Each month a budget's period made to last until its next schedule starts in, with the
    /// schedule asked for before that.
    stretches: Vec<(CalendarMonth, PlanSchedule)>,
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
        let (spans, stretches) = in_force(first, changes);
        Ok(Self {
            timeline: merged(ended(spans)),
            stretches,
        })
    }

    /// One schedule for every month.
    #[must_use]
    pub fn always(schedule: PlanSchedule) -> Self {
        Self {
            timeline: vec![ScheduleSpan {
                span: MonthSpan::ALWAYS,
                schedule,
            }],
            stretches: Vec::new(),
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
        self.span_of(month).schedule
    }

    fn span_of(&self, month: CalendarMonth) -> &ScheduleSpan {
        let after = self
            .timeline
            .partition_point(|one| one.span.from.is_none_or(|from| from <= month));
        &self.timeline[after.saturating_sub(1)]
    }

    /// The schedule `month` goes back to when what waits after it is taken back: the one in force,
    /// or, for a budget's period made to last until its next schedule, the one asked for, which
    /// ends when the item now does.
    #[must_use]
    pub fn without_waiting(&self, month: CalendarMonth) -> PlanSchedule {
        let now = self.span_of(month);
        let mut kept = asked_for(&self.stretches, now.span.from, now.schedule);
        if let (
            PlanSchedule::Recurring { end_on, .. },
            PlanSchedule::Recurring { end_on: last, .. },
        ) = (&mut kept, now.schedule)
        {
            *end_on = last;
        }
        kept
    }

    /// The days of `month` the item falls on.
    #[must_use]
    pub fn occurrences_in(&self, month: CalendarMonth) -> Vec<Date> {
        super::occurrences_in(&self.in_force(month), month)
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

/// The schedules that are ever in force, with the months they are. Each change replaces what was to
/// start from the month it was asked for on, and until it starts the one before goes on: a longer
/// budget's period under way then runs until that month, whenever it would have ended.
///
/// Also answers each month a period made to last starts in, with the schedule that was asked for.
fn in_force(
    first: PlanSchedule,
    changes: &[ScheduleChange],
) -> (Vec<ScheduleSpan>, Vec<(CalendarMonth, PlanSchedule)>) {
    let mut held: Vec<(Option<CalendarMonth>, PlanSchedule)> = vec![(None, first)];
    let mut stretches: Vec<(CalendarMonth, PlanSchedule)> = Vec::new();
    for change in changes {
        let asked = change.effective_from;
        held.retain(|(from, _)| from.is_none_or(|from| from < asked));
        stretches.retain(|(from, _)| *from < asked);
        if change.starts > asked
            && let Some(&(from, before)) = held.last()
            && let Some(stretched) = before.stretched(asked, change.starts)
        {
            stretches.push((asked, asked_for(&stretches, from, before)));
            held.push((Some(asked), stretched));
        }
        held.push((Some(change.starts), change.schedule));
    }
    let starts: Vec<Option<CalendarMonth>> = held.iter().map(|(from, _)| *from).collect();
    let spans = held
        .into_iter()
        .enumerate()
        .map(|(index, (from, schedule))| ScheduleSpan {
            span: MonthSpan {
                from,
                until: starts.get(index + 1).copied().flatten(),
            },
            schedule,
        })
        .collect();
    (spans, stretches)
}

/// What was asked for of `schedule`, in force since `from`: another only when `stretches` says it
/// is a period made to last.
fn asked_for(
    stretches: &[(CalendarMonth, PlanSchedule)],
    from: Option<CalendarMonth>,
    schedule: PlanSchedule,
) -> PlanSchedule {
    stretches
        .iter()
        .find(|(starts, _)| Some(*starts) == from)
        .map_or(schedule, |(_, asked)| *asked)
}

/// `spans` with the item's end as last said. When an item ends is one fact about it, not about a
/// schedule, so each takes the end of the one after it: a past end takes away the dates since, and
/// one put right gives them back. Only a schedule whose first date is after the end is the item
/// taken up again, and what ended before it stays ended.
fn ended(mut spans: Vec<ScheduleSpan>) -> Vec<ScheduleSpan> {
    let mut later: Option<(Date, Option<Date>)> = None;
    for one in spans.iter_mut().rev() {
        let PlanSchedule::Recurring {
            anchor_on, end_on, ..
        } = &mut one.schedule
        else {
            continue;
        };
        if let Some((first_on, last_word)) = later
            && end_on.is_none_or(|end| first_on <= end)
        {
            *end_on = last_word;
        }
        later = Some((*anchor_on, *end_on));
    }
    spans
}

/// `spans` with each run of one schedule as one span, so a change undone leaves no trace.
fn merged(spans: Vec<ScheduleSpan>) -> Vec<ScheduleSpan> {
    let mut found: Vec<ScheduleSpan> = Vec::with_capacity(spans.len());
    for one in spans {
        match found.last_mut() {
            Some(last) if last.schedule == one.schedule => last.span.until = one.span.until,
            _ => found.push(one),
        }
    }
    found
}

#[cfg(test)]
mod tests;
