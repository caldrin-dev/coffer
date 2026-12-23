//! What a month's buckets are worked out from, and what they answer (money redesign §4.2, §10).

use jiff::civil::Date;
use serde::Serialize;

use super::pace::Pace;
use super::period::BucketPeriod;
use crate::forecast::{Blocker, Caution, ForecastInput, ForecastStatus, FreeMoney};
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::{Currency, Money};
use crate::plan::{CalendarMonth, PlanTier};

/// Everything one month's buckets read, gathered by the caller at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketsInput {
    /// The forecast's input at the household's today for this month, and at the month's last day
    /// for a past one. `spent_transactions` run past that day, through the month after, so that a
    /// late payment pays its bill; everything else stops at `as_of`.
    pub forecast: ForecastInput,
    /// The month `forecast.as_of` falls in.
    pub month: CalendarMonth,
    /// What [`long_budgets_spent`](super::long_budgets_spent) says of `forecast.items` and
    /// `month`: one per budget that [`long_budgets`](super::long_budgets) lists.
    pub long_period_spent: Vec<PeriodSpent>,
    /// Free money at the same day, from the same input. Only read for this month.
    pub free_money: Option<FreeMoney>,
}

/// What a budget that repeats less often than monthly spent over its period, through `as_of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeriodSpent {
    pub item: PlannedItemId,
    /// Its share of what its category spent each month past the bills and the budgets repeating
    /// monthly or more often. Never below 0.
    pub spent_minor: i64,
}

/// For one month, what every bill, budget and goal planned, spent and has left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Buckets {
    pub month: CalendarMonth,
    /// The day it is worked out at: the household's today, or a past month's last day. A bill of
    /// a past month may have been paid after it.
    pub as_of: Date,
    /// Whether `month` is the household's current one.
    pub current: bool,
    /// By tier (`must_pay`, `essentials`, `flexible`), then name, then item.
    pub buckets: Vec<Bucket>,
    /// By name, then item.
    pub goals: Vec<GoalBucket>,
    /// One per currency, sorted by currency. Never added together.
    pub totals: Vec<BucketTotals>,
    /// One per currency in use, sorted by currency. Null for a past month: what the emergency
    /// fund holds is only known today.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub emergency_funds: Option<Vec<EmergencyFundBucket>>,
    /// `unavailable` when no currency has a balance to read spending by, so what was spent isn't
    /// known; `provisional` with any blocker or caution; `firm` otherwise.
    pub status: ForecastStatus,
    pub blockers: Vec<Blocker>,
    pub cautions: Vec<Caution>,
}

/// What a bucket is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BucketKind {
    /// Recurring, and each occurrence is paid by one payment.
    Bill,
    /// Recurring, and its category's spending uses it up.
    Budget,
    /// Planned once, and paid by one payment.
    OneOff,
}

/// One planned outflow in one month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Bucket {
    pub item: PlannedItemId,
    pub name: String,
    pub tier: PlanTier,
    pub kind: BucketKind,
    pub category: CategoryId,
    /// The month the values used here took effect from; null when they are the item's first.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub effective_from: Option<CalendarMonth>,
    /// Its occurrences in the month, or in `period`, at the values in force in the month.
    pub planned: Money,
    /// For a bill or a one-off, what paid it, or its planned amount where a person settled it as
    /// paid. For a budget, its share of the category's spending, never below 0, so that each
    /// purchase counts on one budget. Those sharing a category are used up in date order, and the
    /// last carries what is past them all; one that repeats less often than monthly comes after
    /// the others, and only what a month spent past them counts for it.
    pub spent: Money,
    /// What it still needs, never below 0. For a bill or a one-off, its unpaid occurrences: one
    /// paid for less, or skipped, needs nothing.
    pub left: Money,
    /// How far spending went past the plan, never below 0. A bill's occurrences don't make up for
    /// each other, so one may have both `left` and `over`.
    pub over: Money,
    /// The whole months `planned` and `spent` cover, for a budget that repeats less often than
    /// monthly; null for any other bucket, which covers `month`.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub period: Option<BucketPeriod>,
    /// Only for this month's budgets that repeat monthly or more often.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub pace: Option<Pace>,
}

/// One goal, at `as_of`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GoalBucket {
    pub item: PlannedItemId,
    pub name: String,
    pub target: Money,
    pub start_on: Date,
    pub due_on: Date,
    pub completed: bool,
    /// What should be set aside by `as_of`, less what was spent, as free money counts it: 0 once
    /// the goal is completed.
    pub set_aside: Money,
    /// The spending linked to it, never below 0.
    pub spent: Money,
    /// The target less `spent`, never below 0.
    pub remaining: Money,
}

/// One currency's buckets added up, goals left out. A budget that repeats less often than monthly
/// adds its whole period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct BucketTotals {
    pub currency: Currency,
    pub planned: Money,
    pub spent: Money,
    pub left: Money,
    pub over: Money,
    /// Free money today. Null for a past month, or when a blocker leaves the currency without a
    /// number.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub free_money: Option<Money>,
}

/// One currency's emergency fund today, as free money counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EmergencyFundBucket {
    pub currency: Currency,
    /// The target in money; null when none is set.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub target: Option<Money>,
    /// How much of the target the cash covers, 0 when none is set. Null when a blocker leaves the
    /// currency without a number.
    #[cfg_attr(feature = "openapi", schema(required))]
    pub held: Option<Money>,
}
