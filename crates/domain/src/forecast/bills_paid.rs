//! What paid each bill of a month, as the forecast matches it. The month's buckets and plan
//! versus actual read it from here, so neither can disagree with the forecast about a payment.

use jiff::civil::Date;

use super::reduction::{ItemAdjustment, reduce};
use super::settled::settlement_of;
use super::{ForecastError, ForecastInput, ItemInput, LineSource, PaidBy, months_after};
use crate::money::Money;
use crate::plan::{CalendarMonth, PlanDirection, PlanSpending, SettlementKind};

/// One occurrence of a stored recurring bill or one-off outflow, and what paid it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaidOccurrence {
    pub source: LineSource,
    pub on: Date,
    pub planned: Money,
    /// `None` when no transaction matched it, or a person settled it.
    pub paid: Option<PaidBy>,
    /// What a person said of its month.
    pub settled: Option<SettlementKind>,
}

/// Each occurrence in `month` of a stored bill or one-off in `input`, and what paid it, as the
/// forecast at `input.as_of` (the month's last day, or today) matches them. By date, and in the
/// items' order on the same day.
///
/// # Errors
/// Returns [`ForecastError::OutOfRange`] when a total does not fit in `i64`.
pub fn bills_paid_in(
    input: &ForecastInput,
    month: CalendarMonth,
) -> Result<Vec<PaidOccurrence>, ForecastError> {
    let reduction = reduce(input, months_after(input.as_of, input.horizon_months))?;
    let mut bills: Vec<PaidOccurrence> = input
        .items
        .iter()
        .zip(&reduction.by_item)
        .filter(|(item, _)| is_stored_bill(item))
        .flat_map(|(item, adjustment)| occurrences_paid(item, adjustment, month))
        .collect();
    bills.sort_by_key(|bill| bill.on);
    Ok(bills)
}

/// A stored outflow that isn't a budget. A goal has no occurrences, so it lists none.
fn is_stored_bill(item: &ItemInput) -> bool {
    matches!(item.source, LineSource::PlannedItem { .. })
        && item.direction == PlanDirection::Outflow
        && item.spending != Some(PlanSpending::Budget)
}

fn occurrences_paid(
    item: &ItemInput,
    adjustment: &ItemAdjustment,
    month: CalendarMonth,
) -> impl Iterator<Item = PaidOccurrence> {
    item.occurrences_in(month)
        .into_iter()
        .map(move |on| PaidOccurrence {
            source: item.source,
            on,
            planned: item.amount,
            paid: adjustment
                .payments
                .iter()
                .find(|payment| payment.on == on)
                .and_then(|payment| payment.paid_by),
            settled: settlement_of(item, on),
        })
}
