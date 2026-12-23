//! What holds whatever the amounts.

use proptest::{prop_assert, prop_assert_eq, proptest};

use super::{TODAY, answer, input, money, point};
use crate::future::{FutureInput, FutureSettings, GROWTH_SPREAD_BP, compute_future, grow};

/// 10^12 minor units: 25 years at the highest growth stay inside `i64`.
const LARGE: i64 = 1_000_000_000_000;

fn projected(start: i64, saving: i64, growth_bp: i32, target: i64) -> FutureInput {
    FutureInput {
        settings: FutureSettings {
            target: Some(money(target, "USD")),
            growth_bp: Some(growth_bp),
            monthly_saving: Some(money(saving, "USD")),
            include_house: false,
        },
        ..input(start)
    }
}

proptest! {
    #[test]
    fn the_range_is_ordered(
        start in -LARGE..=LARGE,
        saving in -LARGE / 100..=LARGE / 100,
        growth_bp in -500..=1_500_i32,
        target in 1..=LARGE * 10,
    ) {
        let future = answer(&projected(start, saving, growth_bp, target));
        for ((low, likely), high) in
            future.pessimistic.iter().zip(&future.likely).zip(&future.optimistic)
        {
            prop_assert!(low.value.minor_units <= likely.value.minor_units);
            prop_assert!(likely.value.minor_units <= high.value.minor_units);
        }
        let reach = future.target.unwrap();
        // A date missing is later than any.
        let or_never = |on: Option<jiff::civil::Date>| on.unwrap_or(jiff::civil::Date::MAX);
        prop_assert!(or_never(reach.earliest) <= or_never(reach.likely));
        prop_assert!(or_never(reach.likely) <= or_never(reach.latest));
    }

    #[test]
    fn the_lines_are_the_three_growths_for_a_household_that_owns_and_saves(
        start in 0..=LARGE,
        saving in 0..=LARGE / 100,
        growth_bp in -500..=1_500_i32,
    ) {
        let future = answer(&projected(start, saving, growth_bp, 1));
        for (line, growth_bp) in [
            (&future.pessimistic, growth_bp - GROWTH_SPREAD_BP),
            (&future.likely, growth_bp),
            (&future.optimistic, growth_bp + GROWTH_SPREAD_BP),
        ] {
            for (months, point) in (0_u32..).step_by(12).zip(line) {
                let grown = grow(i128::from(start), i128::from(saving), growth_bp, months);
                prop_assert_eq!(Ok(i128::from(point.value.minor_units)), grown);
            }
        }
    }

    #[test]
    fn zero_growth_is_linear_for_any_inputs(
        start in -LARGE..=LARGE,
        saving in -LARGE..=LARGE,
        months in 0..=300_u32,
    ) {
        let (start, saving) = (i128::from(start), i128::from(saving));
        prop_assert_eq!(
            grow(start, saving, 0, months),
            Ok(start + i128::from(months) * saving)
        );
    }

    #[test]
    fn history_never_includes_the_house_when_left_out(
        rest in -LARGE..=LARGE,
        house in -LARGE..=LARGE,
    ) {
        let mut home = input(0);
        home.history = vec![point(TODAY, rest + house, house)];
        let future = answer(&home);
        prop_assert_eq!(future.history[0].value.minor_units, rest);
        prop_assert_eq!(future.likely[0].value.minor_units, rest);
    }

    #[test]
    fn no_input_panics(
        total in proptest::num::i64::ANY,
        house in proptest::num::i64::ANY,
        saving in proptest::num::i64::ANY,
        growth_bp in proptest::num::i32::ANY,
        target in proptest::num::i64::ANY,
    ) {
        let mut any = projected(total, saving, growth_bp, target);
        any.history = vec![point(TODAY, total, house)];
        // Any answer or refusal will do: what is checked is that there is one.
        let _ = compute_future(&any);
        any.settings.growth_bp = None;
        let _ = compute_future(&any);
    }
}
