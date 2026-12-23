//! A goal's progress, as a month's buckets and free money count it.

use coffer_domain::forecast::goal_draws;
use coffer_domain::money::Money;
use coffer_domain::plan::{
    CalendarMonth, GoalDraw, GoalSpending, PlanSchedule, goal_accrued, goal_remaining,
    goal_set_aside,
};
use coffer_store::{GoalsUsed, PlannedItemRecord};
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

use crate::ledger::covers::cover_inputs;

/// How far a goal has come, at the household's today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct GoalProgress {
    /// The share of the target its schedule says should have been put aside by today, whatever
    /// was spent.
    pub accrued: Money,
    /// What should be set aside today: `accrued` less `spent` and `short`, never below 0. 0 once
    /// the goal is completed.
    pub set_aside: Money,
    /// The spending linked to it in its target's currency, never below 0.
    pub spent: Money,
    /// Up to this much of `spent`, and never more than the goal's amount, is dated on or before
    /// the day the goal starts (a refund since can make part of it later spending's). It may be
    /// the goal's own, paid early, or an earlier round's: the forecast's `goal_spent_by_start`
    /// caution says it. 0 once the goal is completed.
    pub spent_by_start: Money,
    /// What is linked to it in another currency than its target's, one net amount per currency,
    /// positive for spending and negative where more was refunded than spent: it is not in
    /// `spent` and changes no other number.
    pub other_currencies: Vec<Money>,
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
        let linked = used.spent.iter().filter(|one| one.goal == item.id);
        let spending =
            GoalSpending::sorted(item.amount.currency, linked.clone().map(|one| one.spent));
        let by_start = spending.spent_by_start(item.amount, linked.map(|one| one.by_start));
        let GoalSpending {
            counted_minor: spent_minor,
            other_currencies,
        } = spending;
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
            spent_by_start: money(if completed { 0 } else { by_start }),
            other_currencies,
            drawn: money(taken),
            short: money(set_aside(&[]) - has),
            remaining: money(goal_remaining(target, spent_minor)),
        })
    }
}
