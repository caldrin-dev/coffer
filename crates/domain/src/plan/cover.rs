//! Covers (money redesign §4.1, §4.6, §10.2, §10.7): who may take whose overspend. An overspend
//! comes out of free money unless a person takes it from another bucket, a goal or the emergency
//! fund. What a cover then does to the month's numbers is in
//! [`forecast`](crate::forecast::CoverInput).

use serde::{Deserialize, Serialize};

use crate::ids::PlannedItemId;
use crate::money::{Currency, Money};
use crate::plan::{PlanError, PlanTier, validate_amount};

/// Where a cover takes its money from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", content = "item", rename_all = "snake_case")]
pub enum CoverSource {
    /// Another bucket or a goal, by its planned item.
    Bucket(PlannedItemId),
    /// The emergency fund of the cover's currency.
    EmergencyFund,
}

/// A cover someone asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverRequest {
    pub from: CoverSource,
    /// The bucket that is over.
    pub to: PlannedItemId,
    pub amount: Money,
    /// Whether a person said to take it from a goal or the emergency fund.
    pub confirmed: bool,
}

impl CoverRequest {
    /// Every forecast reads every cover, so a month holds only so many.
    pub const MAX_A_MONTH: usize = 200;
}

/// What the month says of one side of a cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverSide {
    /// `None` for income.
    pub tier: Option<PlanTier>,
    pub currency: Currency,
    /// For a source, what it can give: a bucket's `left` or a goal's `set_aside`. For the target,
    /// its `uncovered`.
    pub has_minor: i64,
}

/// Whether money set in `from` may cover an overspend in `to` (§4.1). Must pay never lends, and
/// receives only from a goal or the emergency fund, which isn't a tier; a goal never receives.
#[must_use]
pub fn may_lend(from: PlanTier, to: PlanTier) -> bool {
    match from {
        PlanTier::MustPay => false,
        PlanTier::Essentials => to == PlanTier::Essentials,
        PlanTier::Flexible => matches!(to, PlanTier::Essentials | PlanTier::Flexible),
        PlanTier::SavingToward => to != PlanTier::SavingToward,
    }
}

/// Checks `request` against the month as it stands: `from` is its source, `None` for the emergency
/// fund or an item that isn't in the month's plan, and `to` its target. The emergency fund is
/// bounded only by the target, since it keeps no balance of its own (§4.4).
///
/// # Errors
/// The first [`PlanError`] found: one of the `Cover…` variants, or [`PlanError::InvalidAmount`] for
/// an amount that isn't positive.
pub fn check_cover(
    request: &CoverRequest,
    from: Option<&CoverSide>,
    to: &CoverSide,
) -> Result<(), PlanError> {
    let currency = request.amount.currency;
    if request.from == CoverSource::Bucket(request.to) {
        return Err(PlanError::CoverToItself);
    }
    let target = to
        .tier
        .filter(|&tier| tier != PlanTier::SavingToward)
        .ok_or(PlanError::CoverTargetNotBucket)?;
    let (available, needs_confirmation) = match request.from {
        CoverSource::EmergencyFund => (None, true),
        CoverSource::Bucket(_) => {
            let from = from.ok_or(PlanError::CoverNotAllowed)?;
            let tier = from.tier.ok_or(PlanError::CoverNotAllowed)?;
            if tier == PlanTier::MustPay {
                return Err(PlanError::CoverFromMustPay);
            }
            if !may_lend(tier, target) {
                return Err(PlanError::CoverNotAllowed);
            }
            if from.currency != currency {
                return Err(PlanError::CoverCurrencyDiffers);
            }
            (Some(from.has_minor), tier == PlanTier::SavingToward)
        }
    };
    if to.currency != currency {
        return Err(PlanError::CoverCurrencyDiffers);
    }
    validate_amount(request.amount)?;
    let most = available.map_or(to.has_minor, |has| has.min(to.has_minor));
    if request.amount.minor_units > most {
        return Err(PlanError::CoverTooLarge);
    }
    if needs_confirmation && !request.confirmed {
        return Err(PlanError::CoverNeedsConfirmation);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
