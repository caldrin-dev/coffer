//! The currency a goal's spending counts in (spec §8.9 R8). A goal's target may change currency
//! while nothing is linked to it, and a purchase is linked in the currency its own month planned, so
//! what is linked may be in another currency than the target a month reads.

use std::collections::BTreeMap;

use crate::money::{Currency, Money};

/// What is linked to a goal, sorted by whether its target can count it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoalSpending {
    /// In the target's currency, in minor units, negative when more came back than was spent: the
    /// need takes that for nothing spent ([`goal_need`](crate::plan::goal_need)).
    pub counted_minor: i64,
    /// In any other, one amount per currency that isn't 0, ordered by currency, negative when more
    /// came back than was spent. It lowers nothing: the goal needs too much rather than too little.
    pub other_currencies: Vec<Money>,
}

impl GoalSpending {
    /// How much of what lowers the goal's need was spent by its start, given `early`, what of
    /// the linked amounts is dated on or before it, and `target`, the goal's amount: never more
    /// than what counts or than the target, and never below 0. A refund after the start may be
    /// of either, so this is the most that can be early spending's.
    #[must_use]
    pub fn spent_by_start(&self, target: Money, early: impl IntoIterator<Item = Money>) -> i64 {
        Self::sorted(target.currency, early)
            .counted_minor
            .min(self.counted_minor)
            .min(target.minor_units)
            .max(0)
    }

    /// The amounts `linked` to a goal whose target is in `currency`. The buckets, the forecast, a
    /// goal's progress and plan versus actual all sort them here, each with the currency of the
    /// month it answers for.
    #[must_use]
    pub fn sorted(currency: Currency, linked: impl IntoIterator<Item = Money>) -> Self {
        let mut by_currency: BTreeMap<Currency, i64> = BTreeMap::new();
        for amount in linked {
            let sum = by_currency.entry(amount.currency).or_default();
            *sum = sum.saturating_add(amount.minor_units);
        }
        let counted_minor = by_currency.remove(&currency).unwrap_or(0);
        Self {
            counted_minor,
            other_currencies: by_currency
                .into_iter()
                .filter(|&(_, minor_units)| minor_units != 0)
                .map(|(currency, minor_units)| Money {
                    minor_units,
                    currency,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GoalSpending;
    use crate::money::{Currency, Money};

    fn of(code: &str, minor_units: i64) -> Money {
        Money {
            minor_units,
            currency: Currency::parse(code).unwrap(),
        }
    }

    #[test]
    fn only_the_targets_currency_counts_and_each_other_is_kept_apart() {
        let linked = [
            of("JPY", 10_000),
            of("USD", 300),
            of("EUR", 40),
            of("USD", 50),
            of("EUR", 2),
        ];

        let sorted = GoalSpending::sorted(Currency::parse("USD").unwrap(), linked);

        assert_eq!(sorted.counted_minor, 350);
        assert_eq!(sorted.other_currencies, [of("EUR", 42), of("JPY", 10_000)]);
    }

    #[test]
    fn spent_by_start_is_within_what_counts_and_never_below_nothing() {
        let dollars = Currency::parse("USD").unwrap();
        let sorted = GoalSpending::sorted(dollars, [of("USD", 900)]);
        let by_start = |early| sorted.spent_by_start(of("USD", 1_000), [early]);
        let smaller = sorted.spent_by_start(of("USD", 500), [of("USD", 900)]);
        assert_eq!(smaller, 500, "no more than lowers the need");

        assert_eq!(by_start(of("USD", 1_200)), 900, "part came back since");
        assert_eq!(by_start(of("USD", 400)), 400, "part was spent since");
        assert_eq!(by_start(of("USD", -50)), 0, "more came back than went");
        assert_eq!(by_start(of("EUR", 400)), 0, "another currency");
    }

    #[test]
    fn another_currency_that_nets_to_nothing_is_not_said() {
        let linked = [of("JPY", 500), of("JPY", -500)];

        let sorted = GoalSpending::sorted(Currency::parse("USD").unwrap(), linked);

        assert_eq!(sorted, GoalSpending::default());
    }
}
