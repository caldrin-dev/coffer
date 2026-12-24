//! Why a plan value was rejected.

use super::{
    MAX_EMERGENCY_FUND_MONTHS, MAX_EVERY, MAX_HORIZON_MONTHS, MAX_PLAN_AMOUNT_MINOR, MAX_PLAN_YEAR,
    MAX_STALE_AFTER_DAYS, MIN_HORIZON_MONTHS, MIN_PLAN_YEAR, PlannedItemName,
    SETTLEMENT_WINDOW_MONTHS,
};

/// Why a plan value was rejected. Messages never echo the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PlanError {
    #[error(
        "name must be 1 to {max} characters without control characters",
        max = PlannedItemName::MAX_CHARS
    )]
    InvalidName,
    #[error("amount must be between 1 and {MAX_PLAN_AMOUNT_MINOR} minor units")]
    InvalidAmount,
    #[error("every must be 1 to {MAX_EVERY}")]
    InvalidEvery,
    #[error("dates must fall in the years {MIN_PLAN_YEAR} to {MAX_PLAN_YEAR}")]
    DateOutOfRange,
    #[error("the end date cannot be before the anchor date")]
    EndBeforeAnchor,
    #[error("a goal's due date must be after its start date")]
    GoalDatesInverted,
    #[error("a goal must be an outflow")]
    GoalMustBeOutflow,
    #[error("a fixed emergency fund must be between 0 and {MAX_PLAN_AMOUNT_MINOR} minor units")]
    InvalidEmergencyFund,
    #[error("a threshold must be between 0 and {MAX_PLAN_AMOUNT_MINOR} minor units")]
    InvalidThreshold,
    #[error("the horizon must be {MIN_HORIZON_MONTHS} to {MAX_HORIZON_MONTHS} months")]
    InvalidHorizon,
    #[error("stale after must be 1 to {MAX_STALE_AFTER_DAYS} days")]
    InvalidStaleDays,
    #[error("emergency fund months must be 1 to {MAX_EMERGENCY_FUND_MONTHS}")]
    InvalidEmergencyFundMonths,
    #[error("unknown plan direction")]
    UnknownDirection,
    #[error("unknown interval unit")]
    UnknownIntervalUnit,
    #[error("unknown plan item type")]
    UnknownItemType,
    #[error("unknown plan spending kind")]
    UnknownSpending,
    #[error("a settlement must fall within {SETTLEMENT_WINDOW_MONTHS} months of today")]
    SettlementOutOfWindow,
    #[error("unknown settlement kind")]
    UnknownSettlementKind,
    #[error("unknown plan tier")]
    UnknownTier,
    #[error("income has no tier")]
    IncomeHasNoTier,
    #[error("a goal is always saving toward")]
    GoalIsSavingToward,
    #[error("only a goal is saving toward")]
    OnlyGoalSavesToward,
    #[error("only this month's or next month's plan can change")]
    PastVersion,
    #[error("effective_from must be this_month, next_month or YYYY-MM")]
    InvalidEffectiveFrom,
    #[error("only a recurring item can change from next month")]
    NextMonthNeedsRecurring,
    #[error("a one-off in a past month keeps its amount, category and tier")]
    PastOneOffKeepsValues,
    #[error("only a recurring item's schedule changes by month")]
    ScheduleChangeNeedsRecurring,
    #[error("a planned item needs at least one version")]
    EmptyVersions,
    #[error("the versions of a planned item must be numbered in order")]
    UnorderedVersions,
    #[error("must pay money never covers anything else")]
    CoverFromMustPay,
    #[error("this source can't cover this bucket")]
    CoverNotAllowed,
    #[error("a cover from a goal or the emergency fund needs a person's confirmation")]
    CoverNeedsConfirmation,
    #[error("a cover can't be more than the source has or the bucket is over")]
    CoverTooLarge,
    #[error("a cover's source, bucket and amount must be in one currency")]
    CoverCurrencyDiffers,
    #[error("a bucket can't cover itself")]
    CoverToItself,
    #[error("only a bill, a budget or a one-off of this month can be covered")]
    CoverTargetNotBucket,
    #[error("no emergency fund is set in this currency, so it can't cover anything")]
    CoverFundNotSet,
}
