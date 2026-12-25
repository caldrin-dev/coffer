//! Net worth over time (spec §6.9, §8.10): the daily value of each account, the
//! periods a report answers for, the report, and why net worth moved between two days
//! (`change.rs`). Pure and exact: each account is rounded on its own, and totals add up the
//! rounded values in `i128`.

mod change;
mod daily;
mod periods;
mod report;
mod types;

pub use change::{
    ChangeAccount, ChangeLeg, ChangeLine, ChangeLink, ChangePosted, ChangeWindow, CurrencyChange,
    InvestmentChange, InvestmentsChange, InvestmentsTotal, NEARBY_DAYS, NetWorthChange,
    NetWorthChangeCaution, NetWorthChangeInput, NetWorthChangeParts, NetWorthDay,
    UnexplainedAmount, UnexplainedReason, change_window, net_worth_change,
};
pub use daily::{DailyValue, MIN_VALUE_DATE, SnapshotPoint, daily_values};
pub use periods::{MAX_POINTS, NetWorthInterval, PeriodEnd, period_ends};
pub use report::net_worth_report;
pub use types::{
    AccountPoint, AccountSeries, ConversionState, CurrencyState, LiquidityLine, ManualRateUse,
    NetWorthBlocker, NetWorthBucket, NetWorthCaution, NetWorthError, NetWorthInput, NetWorthPoint,
    NetWorthReport, NetWorthStatus, NetWorthValueError, NotCountedReason, RateMissingReason,
    ReportAccount,
};

#[cfg(test)]
mod tests;
