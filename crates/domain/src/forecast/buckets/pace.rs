//! A budget's pace (money redesign §4.2, §10.10): the share of the month gone by beside the share
//! of the plan spent.

use jiff::civil::Date;
use serde::Serialize;

use crate::plan::div_half_even;

/// How fast a budget is being spent, linear over the calendar month. In thousandths, rounded
/// half-even.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Pace {
    /// The days gone by, today included, over the days in the month.
    pub elapsed_permille: u16,
    /// What was spent over what was planned: past 1000 when the budget is overspent. A share too
    /// large to write reads as the largest there is.
    pub spent_permille: u32,
    /// Whether the budget is being spent faster than the month goes by.
    pub ahead: bool,
}

/// The pace on `today` of a budget that spent `spent` of `planned` this month. `None` for one
/// that plans nothing.
pub(super) fn pace(today: Date, planned: i128, spent: i128) -> Option<Pace> {
    if planned <= 0 {
        return None;
    }
    let elapsed = div_half_even(
        i128::from(today.day()) * 1000,
        i128::from(today.days_in_month()),
    );
    let elapsed_permille = u16::try_from(elapsed).ok()?;
    let spent_permille =
        u32::try_from(div_half_even(spent.max(0) * 1000, planned)).unwrap_or(u32::MAX);
    Some(Pace {
        elapsed_permille,
        spent_permille,
        ahead: spent_permille > u32::from(elapsed_permille),
    })
}
