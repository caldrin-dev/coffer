//! A goal's progress, as a month's buckets and free money count it.

use coffer_domain::forecast::goal_draws;
use coffer_domain::money::Money;
use coffer_domain::plan::{
    CalendarMonth, GoalDraw, PlanSchedule, goal_accrued, goal_remaining, goal_set_aside,
};
use coffer_store::{GoalsUsed, PlannedItemRecord};
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use crate::ledger::covers::cover_inputs;

/// How far a goal has come, at the household's today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct GoalProgress {
    /// The share of the target its schedule says should have been put aside by today, whatever
    /// was spent.
    pub accrued: Money,
    /// What should be set aside today: `accrued` less `spent` and `short`, never below 0. 0 once
    /// the goal is completed.
    pub set_aside: Money,
    /// The spending linked to it, never below 0.
    pub spent: Money,
    /// What covers took from it for overspent buckets, up to this month.
    pub drawn: Money,
    /// How much less it has set aside than without those covers: 0 once it is completed.
    pub short: Money,
    /// The target less `spent`, never below 0. What was drawn bought nothing of it, so it is
    /// still in here.
    pub remaining: Money,
}

impl GoalProgress {
    /// The progress on `today` of `item`, from which `used` was taken; `None` unless it is a goal.
    pub(super) fn of(item: &PlannedItemRecord, used: &GoalsUsed, today: Date) -> Option<Self> {
        let PlanSchedule::Goal {
            start_on,
            due_on,
            completed,
        } = item.schedule
        else {
            return None;
        };
        let month = CalendarMonth::of(today).ok()?;
        let spent_minor = used
            .spent
            .iter()
            .find(|(goal, _)| *goal == item.id)
            .map_or(0, |(_, spent_minor)| *spent_minor);
        let covers = cover_inputs(&used.covers);
        let draws = goal_draws(&covers, item.id, item.amount.currency, month);
        let target = item.amount.minor_units;
        let set_aside = |draws: &[GoalDraw]| {
            if completed {
                0
            } else {
                goal_set_aside(target, spent_minor, draws, start_on, due_on, today)
            }
        };
        let has = set_aside(&draws);
        let taken = draws
            .iter()
            .fold(0_i64, |sum, draw| sum.saturating_add(draw.amount_minor));
        let money = |minor_units| Money {
            minor_units,
            currency: item.amount.currency,
        };
        Some(Self {
            accrued: money(goal_accrued(target, start_on, due_on, today)),
            set_aside: money(has),
            spent: money(spent_minor.max(0)),
            drawn: money(taken),
            short: money(set_aside(&[]) - has),
            remaining: money(goal_remaining(target, spent_minor)),
        })
    }
}
