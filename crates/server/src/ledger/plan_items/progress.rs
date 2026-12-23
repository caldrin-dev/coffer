//! A goal's progress, as a month's buckets and free money count it.

use coffer_domain::money::Money;
use coffer_domain::plan::{PlanSchedule, goal_accrued, goal_need, goal_remaining};
use coffer_store::PlannedItemRecord;
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;

/// How far a goal has come, at the household's today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct GoalProgress {
    /// The share of the target its schedule says should have been put aside by today, whatever
    /// was spent.
    pub accrued: Money,
    /// What should be set aside today: `accrued` less `spent`, never below 0. 0 once the goal is
    /// completed.
    pub set_aside: Money,
    /// The spending linked to it, never below 0.
    pub spent: Money,
    /// The target less `spent`, never below 0.
    pub remaining: Money,
}

impl GoalProgress {
    /// The progress on `today` of `item`, of which `spent_minor` was spent; `None` unless it is a
    /// goal.
    pub(super) fn of(item: &PlannedItemRecord, spent_minor: i64, today: Date) -> Option<Self> {
        let PlanSchedule::Goal {
            start_on,
            due_on,
            completed,
        } = item.schedule
        else {
            return None;
        };
        let target = item.amount.minor_units;
        let set_aside = if completed {
            0
        } else {
            goal_need(target, spent_minor, start_on, due_on, today)
        };
        let money = |minor_units| Money {
            minor_units,
            currency: item.amount.currency,
        };
        Some(Self {
            accrued: money(goal_accrued(target, start_on, due_on, today)),
            set_aside: money(set_aside),
            spent: money(spent_minor.max(0)),
            remaining: money(goal_remaining(target, spent_minor)),
        })
    }
}
