//! What the household set per currency about when it wants to be asked (money redesign §4.6).

use std::collections::BTreeMap;

use crate::money::{Currency, Money};
use crate::plan::{MAX_PLAN_AMOUNT_MINOR, PlanError};

/// The auto-cover threshold of a currency with none set, in its major units.
const DEFAULT_AUTO_COVER_MAJOR: i64 = 100;

/// One currency's thresholds as set; what is `None` is at its default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CurrencyThresholds {
    /// The most an overspend may be, in minor units, for free money to absorb it without asking.
    pub auto_cover_minor: Option<i64>,
}

/// Every currency's thresholds; a currency missing has the defaults.
pub type Thresholds = BTreeMap<Currency, CurrencyThresholds>;

impl CurrencyThresholds {
    /// The auto-cover threshold in force for `currency`, whose thresholds these are.
    #[must_use]
    pub fn auto_cover(&self, currency: Currency) -> Money {
        self.auto_cover_minor
            .map_or(default_auto_cover(currency), |minor_units| Money {
                minor_units,
                currency,
            })
    }
}

/// The auto-cover threshold of a currency with none set: 100 of its major units.
#[must_use]
pub fn default_auto_cover(currency: Currency) -> Money {
    Money {
        minor_units: DEFAULT_AUTO_COVER_MAJOR * 10_i64.pow(u32::from(currency.exponent())),
        currency,
    }
}

/// Checks a threshold in minor units: 0 to [`MAX_PLAN_AMOUNT_MINOR`].
///
/// # Errors
/// [`PlanError::InvalidThreshold`] out of that range.
pub fn validate_threshold(minor_units: i64) -> Result<(), PlanError> {
    if (0..=MAX_PLAN_AMOUNT_MINOR).contains(&minor_units) {
        Ok(())
    } else {
        Err(PlanError::InvalidThreshold)
    }
}

#[cfg(test)]
mod tests {
    use super::{CurrencyThresholds, default_auto_cover, validate_threshold};
    use crate::money::Currency;
    use crate::plan::{MAX_PLAN_AMOUNT_MINOR, PlanError};

    #[test]
    fn the_default_is_100_major_units() {
        for (code, minor) in [("USD", 10_000), ("JPY", 100), ("KWD", 100_000)] {
            let currency = Currency::parse(code).unwrap();
            assert_eq!(default_auto_cover(currency).minor_units, minor, "{code}");
            let of = |auto_cover_minor| {
                let set = CurrencyThresholds { auto_cover_minor };
                set.auto_cover(currency).minor_units
            };
            assert_eq!(of(None), minor, "{code} with none set");
            assert_eq!(of(Some(0)), 0, "{code} set to always ask");
        }
    }

    #[test]
    fn a_threshold_is_0_to_the_largest_amount() {
        for good in [0, MAX_PLAN_AMOUNT_MINOR] {
            assert_eq!(validate_threshold(good), Ok(()), "at its bounds");
        }
        for bad in [-1, MAX_PLAN_AMOUNT_MINOR + 1] {
            let refused = Err(PlanError::InvalidThreshold);
            assert_eq!(validate_threshold(bad), refused, "past its bounds");
        }
    }
}
