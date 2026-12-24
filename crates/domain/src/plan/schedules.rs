//! A planned item's schedule by month: a recurring item may take a new one from this month or
//! next, and each month reads the one in force in it, so a new day or rhythm never moves a past
//! month's dates. A one-off and a goal have one schedule for every month.

use jiff::civil::Date;

use super::{CalendarMonth, MonthSpan, PlanError, PlanItemType, PlanSchedule};

/// A schedule a recurring item took after its first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleChange {
    /// The first month it says the dates of.
    pub effective_from: CalendarMonth,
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
        Ok(Self {
            timeline: merged(ended(in_force(first, changes))),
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
        let after = self
            .timeline
            .partition_point(|one| one.span.from.is_none_or(|from| from <= month));
        self.timeline[after.saturating_sub(1)].schedule
    }

    /// The days of `month` the item falls on.
    #[must_use]
    pub fn occurrences_in(&self, month: CalendarMonth) -> Vec<Date> {
        super::occurrences_in(&self.in_force(month), month)
    }

    /// Whether the item recurs over `month`, whether or not a date falls there
    /// ([`PlanSchedule::runs_in`]). After a change to a schedule that repeats less often than
    /// monthly, it does from that one's first date, or at once while a longer period is under way,
    /// as a budget's buckets say.
    #[must_use]
    pub fn runs_in(&self, month: CalendarMonth) -> bool {
        let schedule = self.in_force(month);
        let Some(earlier) = self
            .before(month)
            .filter(|_| schedule.repeats_less_than_monthly())
        else {
            return schedule.runs_in(month);
        };
        let ended = matches!(schedule, PlanSchedule::Recurring { end_on: Some(end), .. }
            if end < month.first_day());
        let started = || {
            schedule
                .last_before(month.next().first_day())
                .is_some_and(|on| on >= earlier.until.first_day())
        };
        !ended && (earlier.less_than_monthly || started())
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
        let last = self.timeline.iter().rev().find_map(|one| {
            let end = one.span.until.filter(|end| *end <= until)?;
            let from = one.span.from.map_or(Date::MIN, CalendarMonth::first_day);
            let on = one.schedule.last_before(end.first_day())?;
            (on >= from).then_some((on, one.schedule))
        });
        Some(EarlierSchedule {
            until,
            last_on: last.map(|(on, _)| on),
            // One that ended before the change left no period under way.
            less_than_monthly: last.is_some_and(|(_, one)| {
                let ended = matches!(one, PlanSchedule::Recurring { end_on: Some(end), .. }
                    if end < until.first_day());
                one.repeats_less_than_monthly() && !ended
            }),
        })
    }
}

/// The dates an item had before its schedule changed, as far as the months after need them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EarlierSchedule {
    /// The first month of the new schedule: none of its dates before it ever was the item's.
    pub until: CalendarMonth,
    /// The item's last date before that month.
    pub last_on: Option<Date>,
    /// Whether the schedule that date was on repeats less often than monthly, so that the period
    /// it started runs until the new schedule's first date.
    pub less_than_monthly: bool,
}

/// The rows that are ever in force, with the months they are: the latest written among those that
/// have started.
fn in_force(first: PlanSchedule, changes: &[ScheduleChange]) -> Vec<ScheduleSpan> {
    let started = |index: usize| {
        changes[index..]
            .iter()
            .map(|later| later.effective_from)
            .min()
    };
    let mut found = vec![ScheduleSpan {
        span: MonthSpan {
            from: None,
            until: started(0),
        },
        schedule: first,
    }];
    for (index, change) in changes.iter().enumerate() {
        let until = started(index + 1);
        if until.is_none_or(|until| change.effective_from < until) {
            found.push(ScheduleSpan {
                span: MonthSpan {
                    from: Some(change.effective_from),
                    until,
                },
                schedule: change.schedule,
            });
        }
    }
    found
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
