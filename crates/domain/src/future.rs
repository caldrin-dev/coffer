//! Where net worth is heading (money redesign §4.7): 25 years from today in today's money,
//! as a range, and when a target is reached. Pure and exact: integers only, `i128` inside,
//! and any amount that doesn't fit in `i64` refuses the answer.
//!
//! - A line starts from today's net worth and, each month, grows by the exact twelfth root of
//!   the yearly growth and then takes in the monthly saving ([`grow`]). Growth is real, over
//!   inflation, so every amount is in today's money, at today's exchange rates.
//! - Three growths make the range: the household's, and [`GROWTH_SPREAD_BP`] either side. At
//!   each month `pessimistic` is the lowest of the three values and `optimistic` the highest.
//!   For a household that owns more than it owes and saves, those are simply the lowest and
//!   highest growth. Growth applies to debt too, so for one that owes more than it owns the
//!   highest growth can be the worst of them.
//! - The house is left out unless the household says otherwise, by one rule, [`is_house`].
//! - The monthly saving is what the last 12 complete months say, or what the household set.
//!   Only months wholly after the first transaction count: a month the data starts in the
//!   middle of may hold a salary and none of the bills.
//! - The saving is what crosses the edge of the accounts the lines start from, one rule, in
//!   `saving.rs`. What the data can't tell from a saving, such as the interest in a loan
//!   payment, is a caution.
//!
//! It isn't a prediction. Tax, inflation beyond real growth, and good and bad years aren't
//! modelled.

mod ledger;
mod projection;
mod saving;
mod types;

pub use ledger::{LinkedLeg, SavingAccount, SavingLedger, SavingLine};
pub use projection::{HistoryRange, compute_future, grow, history_range, history_start};
pub use saving::saving_window;
pub use types::{
    Future, FutureBlocker, FutureCaution, FutureError, FutureInput, FutureInputs, FuturePoint,
    FutureSettings, FutureSettingsError, FutureStatus, HistoryPoint, SavingSource, TargetReach,
};

use crate::accounts::{AccountKind, LiquidityClass};
use crate::money::{Currency, Money};

/// How many years ahead the lines go.
pub const HORIZON_YEARS: u8 = 25;
/// The yearly real growth when the household set none, in basis points: 5%.
pub const DEFAULT_GROWTH_BP: i32 = 500;
/// How far either side of the growth the range goes, in basis points: 1.5 points.
pub const GROWTH_SPREAD_BP: i32 = 150;
/// The lowest yearly real growth a household can set, in basis points.
pub const MIN_GROWTH_BP: i32 = -500;
/// The highest yearly real growth a household can set, in basis points.
pub const MAX_GROWTH_BP: i32 = 1_500;
/// The largest target or monthly saving a household can set, in minor units.
pub const MAX_FUTURE_AMOUNT_MINOR: i64 = 1_000_000_000_000_000;

/// Whether an account is part of "the house", left out unless the household counts it: what is
/// hard to sell, every property whatever its class, and every mortgage. No link says which
/// asset a loan is secured by, so a car is left out while its loan stays, which errs low.
#[must_use]
pub fn is_house(liquidity: LiquidityClass, kind: AccountKind) -> bool {
    liquidity == LiquidityClass::Illiquid
        || matches!(kind, AccountKind::Property | AccountKind::Mortgage)
}

/// Whether an account is a loan, whose payments lower what is owed.
pub(crate) fn is_loan(liquidity: LiquidityClass, kind: AccountKind) -> bool {
    liquidity == LiquidityClass::LongTermLiability
        || matches!(
            kind,
            AccountKind::Loan | AccountKind::Mortgage | AccountKind::OtherLiability
        )
}

/// `numerator ÷ denominator` to the nearest whole number, halves away from zero. The
/// denominator is positive.
fn div_half_away(numerator: i128, denominator: i128) -> i128 {
    let (quotient, remainder) = (numerator / denominator, numerator % denominator);
    if remainder.abs() >= denominator - remainder.abs() {
        quotient + numerator.signum()
    } else {
        quotient
    }
}

fn money(minor: i128, currency: Currency) -> Result<Money, FutureError> {
    Ok(Money {
        minor_units: i64::try_from(minor).map_err(|_| FutureError::OutOfRange)?,
        currency,
    })
}

#[cfg(test)]
mod tests;
