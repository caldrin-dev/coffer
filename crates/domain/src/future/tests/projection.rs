//! The lines, the target, the house and the settings.

use jiff::civil::date;

use super::{TODAY, answer, currency, input, money, point};
use crate::accounts::{AccountKind, LiquidityClass};
use crate::future::projection::{SCALE, growth_factor};
use crate::future::{
    FutureBlocker, FutureCaution, FutureError, FutureInput, FuturePoint, FutureSettings,
    FutureSettingsError, FutureStatus, HistoryPoint, SavingSource, TargetReach, compute_future,
    grow, is_house,
};

/// `value` to the twelfth, times `by`, in base 2^32, smallest digit first.
fn twelfth_power_times(value: i128, by: i128) -> Vec<u64> {
    let mut digits = vec![1_u64];
    for factor in std::iter::repeat_n(value, 12).chain([by]) {
        let mut carry = 0_i128;
        for digit in &mut digits {
            let product = i128::from(*digit) * factor + carry;
            *digit = u64::try_from(product % (1 << 32)).unwrap();
            carry = product >> 32;
        }
        while carry > 0 {
            digits.push(u64::try_from(carry % (1 << 32)).unwrap());
            carry >>= 32;
        }
    }
    digits
}

fn at_least(left: &[u64], right: &[u64]) -> bool {
    (left.len(), left.iter().rev().collect::<Vec<_>>())
        >= (right.len(), right.iter().rev().collect::<Vec<_>>())
}

#[test]
fn zero_growth_is_linear() {
    assert_eq!(grow(60_000_000, 300_000, 0, 0), Ok(60_000_000), "no month");
    assert_eq!(grow(60_000_000, 300_000, 0, 7), Ok(62_100_000), "7 months");
    assert_eq!(
        grow(60_000_000, 300_000, 0, 300),
        Ok(150_000_000),
        "25 years"
    );
    assert_eq!(grow(1_000, -300, 0, 5), Ok(-500), "below zero");
}

#[test]
fn one_step_rounds_half_away_from_zero() {
    // 10,000,000 × 1.004074123784 = 10,040,741.23784
    assert_eq!(grow(10_000_000, 0, 500, 1), Ok(10_040_741), "rounds down");
    // 3,125,000,000 × 1.00287089872 = 3,133,971,558.5 exactly
    assert_eq!(
        grow(3_125_000_000, 0, 350, 1),
        Ok(3_133_971_559),
        "half goes up"
    );
    assert_eq!(
        grow(3_125_000_000, 1_000, 350, 1),
        Ok(3_133_972_559),
        "the saving is added after the growth"
    );
}

#[test]
fn twelve_months_compound_to_the_annual_rate() {
    let year = grow(10_000_000, 0, 500, 12).unwrap();
    assert!(
        (10_499_999..=10_500_001).contains(&year),
        "5% a year on 100,000.00 is 105,000.00 within a cent"
    );
}

#[test]
fn the_monthly_factor_is_the_exact_root() {
    assert_eq!(growth_factor(0), Ok(SCALE), "no growth");
    assert_eq!(growth_factor(500), Ok(1_004_074_123_784), "5%");
    for growth_bp in [-650, -500, -1, 1, 350, 500, 650, 1_000, 1_500, 1_650] {
        let factor = growth_factor(growth_bp).unwrap();
        let annual = twelfth_power_times(SCALE, i128::from(10_000 + growth_bp));
        assert!(
            at_least(&twelfth_power_times(factor, 10_000), &annual),
            "{growth_bp} bp: a year of it is at least the annual rate"
        );
        assert!(
            !at_least(&twelfth_power_times(factor - 1, 10_000), &annual),
            "{growth_bp} bp: and no smaller factor is"
        );
    }
}

#[test]
fn negative_values_round_symmetrically() {
    assert_eq!(grow(-10_000_000, 0, 500, 1), Ok(-10_040_741), "one step");
    assert_eq!(
        grow(-3_125_000_000, 0, 350, 1),
        Ok(-3_133_971_559),
        "half goes away from zero"
    );
    for months in [1, 12, 300] {
        assert_eq!(
            grow(-12_345_678, -999, 650, months).unwrap(),
            -grow(12_345_678, 999, 650, months).unwrap(),
            "{months} months mirror"
        );
    }
}

/// 600,000.00 today, 3,000.00 a month, a target of 2,000,000.00.
fn mockup() -> FutureInput {
    FutureInput {
        settings: FutureSettings {
            target: Some(money(200_000_000, "USD")),
            monthly_saving: Some(money(300_000, "USD")),
            ..FutureSettings::default()
        },
        ..input(60_000_000)
    }
}

#[test]
fn the_mockups_headline() {
    // Worked out outside this code: 177, 150 and 215 months at 5%, 6.5% and 3.5%.
    assert_eq!(grow(60_000_000, 300_000, 500, 176), Ok(199_701_352));
    assert_eq!(grow(60_000_000, 300_000, 500, 177), Ok(200_814_960));
    let future = answer(&mockup());
    assert_eq!(
        future.target,
        Some(TargetReach {
            target: money(200_000_000, "USD"),
            already: false,
            likely: Some(date(2041, 10, 15)),
            earliest: Some(date(2039, 7, 15)),
            latest: Some(date(2044, 12, 15)),
        })
    );
    let last = |line: &[FuturePoint]| line.last().unwrap().value;
    assert_eq!(last(&future.pessimistic), money(284_249_574, "USD"));
    assert_eq!(last(&future.likely), money(378_901_665, "USD"));
    assert_eq!(last(&future.optimistic), money(507_901_473, "USD"));
    assert_eq!(future.status, FutureStatus::Firm, "nothing to warn about");
}

#[test]
fn a_target_already_reached() {
    let mut reached = mockup();
    for start in [200_000_000, 200_000_001] {
        reached.history = vec![point(TODAY, start, 0)];
        let target = answer(&reached).target.unwrap();
        assert!(target.already, "at or above the target");
        assert_eq!(target.likely, Some(TODAY), "today");
        assert_eq!(target.earliest, Some(TODAY), "today");
        assert_eq!(target.latest, Some(TODAY), "today");
    }
}

#[test]
fn a_target_never_reached_is_null() {
    let mut never = mockup();
    // Between what the likely line and the optimistic line end at.
    never.settings.target = Some(money(400_000_000, "USD"));
    let target = answer(&never).target.unwrap();
    assert!(!target.already, "not yet");
    assert!(target.earliest.is_some(), "the optimistic line gets there");
    assert_eq!(target.likely, None, "not within 25 years");
    assert_eq!(target.latest, None, "not within 25 years");
}

#[test]
fn a_target_reached_in_the_last_month_counts() {
    let mut last = mockup();
    last.settings.growth_bp = Some(0);
    last.settings.target = Some(money(150_000_000, "USD"));
    assert_eq!(
        answer(&last).target.unwrap().likely,
        Some(date(2052, 1, 15)),
        "300 months of 3,000.00 on 600,000.00"
    );
    last.settings.target = Some(money(150_000_001, "USD"));
    assert_eq!(answer(&last).target.unwrap().likely, None, "one cent more");
}

/// A household that owes: the growth applies to its debt too, so 6.5% gets it out of debt
/// after 297 months and 3.5% after 197. The range still has to be one.
#[test]
fn a_debts_range_stays_in_order() {
    let mut owing = input(-30_000_000);
    owing.settings.monthly_saving = Some(money(200_000, "USD"));
    assert_eq!(grow(-30_000_000, 200_000, 350, 12), Ok(-28_611_739));
    assert_eq!(grow(-30_000_000, 200_000, 650, 12), Ok(-29_479_314));
    let future = answer(&owing);
    assert_eq!(future.pessimistic[1].value, money(-29_479_314, "USD"));
    assert_eq!(future.likely[1].value, money(-29_045_483, "USD"));
    assert_eq!(future.optimistic[1].value, money(-28_611_739, "USD"));

    owing.settings.target = Some(money(1, "USD"));
    let target = answer(&owing).target.unwrap();
    assert_eq!(target.earliest, Some(date(2043, 6, 15)), "197 months");
    assert_eq!(target.likely, Some(date(2046, 6, 15)), "233 months");
    assert_eq!(target.latest, Some(date(2051, 10, 15)), "297 months");
}

#[test]
fn one_point_per_year_for_25_years() {
    let mut leap = input(1_000);
    leap.today = date(2028, 2, 29);
    leap.history = vec![point(leap.today, 1_000, 0)];
    let future = answer(&leap);
    for line in [&future.pessimistic, &future.likely, &future.optimistic] {
        assert_eq!(line.len(), 26, "today and 25 years");
        assert_eq!(line[0].value, money(1_000, "USD"), "from today's value");
        assert_eq!(line[0].on, date(2028, 2, 29), "today");
        assert_eq!(line[1].on, date(2029, 2, 28), "a year without the 29th");
        assert_eq!(line[4].on, date(2032, 2, 29), "back on the 29th");
        assert_eq!(line[25].on, date(2053, 2, 28), "25 years");
    }
}

#[test]
fn the_house_and_its_mortgage_are_left_out() {
    assert!(is_house(LiquidityClass::Illiquid, AccountKind::Property));
    assert!(is_house(
        LiquidityClass::LongTermLiability,
        AccountKind::Mortgage
    ));
    assert!(
        !is_house(LiquidityClass::LongTermLiability, AccountKind::Loan),
        "a car loan stays"
    );
    assert!(!is_house(LiquidityClass::Invested, AccountKind::Brokerage));

    // 100,000.00 beside a 400,000.00 house with 250,000.00 owed on it.
    let mut home = input(0);
    home.history = vec![
        point(date(2026, 11, 30), 24_000_000, 14_000_000),
        HistoryPoint {
            on: date(2026, 12, 31),
            total_minor: None,
            house_minor: 14_500_000,
        },
        point(TODAY, 25_000_000, 15_000_000),
    ];
    let future = answer(&home);
    let inputs = future.inputs.unwrap();
    assert_eq!(inputs.start, money(10_000_000, "USD"));
    assert_eq!(inputs.house_left_out, money(15_000_000, "USD"));
    assert!(!inputs.include_house);
    assert_eq!(
        future.history,
        [
            FuturePoint {
                on: date(2026, 11, 30),
                value: money(10_000_000, "USD")
            },
            FuturePoint {
                on: TODAY,
                value: money(10_000_000, "USD")
            },
        ],
        "history follows the same rule, and a gap stays a gap"
    );
}

#[test]
fn include_house_counts_them() {
    let mut home = input(0);
    home.history = vec![point(TODAY, 25_000_000, 15_000_000)];
    home.settings.include_house = true;
    let future = answer(&home);
    let inputs = future.inputs.unwrap();
    assert_eq!(inputs.start, money(25_000_000, "USD"));
    assert_eq!(inputs.house_left_out, money(0, "USD"), "nothing left out");
    assert!(inputs.include_house);
    assert_eq!(future.history[0].value, money(25_000_000, "USD"));
}

#[test]
fn a_target_in_another_currency_is_ignored() {
    let mut old = mockup();
    old.settings.target = Some(money(200_000_000, "EUR"));
    let future = answer(&old);
    assert_eq!(future.target, None, "never converted silently");
    assert_eq!(future.settings, old.settings, "still answered as stored");
    assert_eq!(future.status, FutureStatus::Provisional);
    assert_eq!(
        future.cautions,
        [FutureCaution::TargetInOtherCurrency {
            currency: currency("EUR")
        }]
    );
}

#[test]
fn settings_choose_the_growth() {
    let mut chosen = input(10_000_000);
    let inputs = answer(&chosen).inputs.unwrap();
    assert_eq!(
        (inputs.growth_bp, inputs.spread_bp, inputs.horizon_years),
        (500, 150, 25),
        "the defaults"
    );
    chosen.settings.growth_bp = Some(-500);
    let future = answer(&chosen);
    assert_eq!(future.inputs.unwrap().growth_bp, -500);
    assert_eq!(
        i128::from(future.likely[1].value.minor_units),
        grow(10_000_000, 0, -500, 12).unwrap()
    );
}

#[test]
fn a_saving_set_overrides_the_data() {
    let mut set = input(0);
    set.saving_months = super::full_year(500_000, 420_000);
    set.settings.monthly_saving = Some(money(-1_000, "USD"));
    let future = answer(&set);
    let inputs = future.inputs.unwrap();
    assert_eq!(inputs.monthly_saving, money(-1_000, "USD"));
    assert_eq!(inputs.saving_source, SavingSource::Set);
    assert_eq!(inputs.monthly_income, money(500_000, "USD"), "still said");
    assert_eq!(inputs.monthly_spending, money(420_000, "USD"), "still said");
    assert_eq!(future.status, FutureStatus::Firm);

    set.settings.monthly_saving = Some(money(-1_000, "EUR"));
    let future = answer(&set);
    let inputs = future.inputs.unwrap();
    assert_eq!(inputs.monthly_saving, money(80_000, "USD"), "the data's");
    assert_eq!(inputs.saving_source, SavingSource::Data);
    assert_eq!(
        future.cautions,
        [FutureCaution::SavingInOtherCurrency {
            currency: currency("EUR")
        }]
    );
}

#[test]
fn a_provisional_net_worth_is_never_firm() {
    let mut unsure = mockup();
    let firm = answer(&unsure);
    unsure.net_worth_provisional = true;
    let future = answer(&unsure);
    assert_eq!(future.status, FutureStatus::Provisional);
    assert_eq!(future.cautions, [FutureCaution::NetWorthProvisional]);
    assert_eq!(
        (future.inputs, future.likely, future.target),
        (firm.inputs, firm.likely, firm.target),
        "it changes no number"
    );
}

#[test]
fn no_display_currency_blocks() {
    let mut unset = mockup();
    unset.display = None;
    let future = answer(&unset);
    assert_eq!(future.status, FutureStatus::Unavailable);
    assert_eq!(future.blockers, [FutureBlocker::NoDisplayCurrency]);
    assert_eq!((future.inputs, future.target), (None, None));
    assert!(future.history.is_empty() && future.likely.is_empty());
}

#[test]
fn no_net_worth_today_blocks() {
    let mut missing = mockup();
    let yesterday = point(date(2027, 1, 14), 1_000, 0);
    let gap = HistoryPoint {
        on: TODAY,
        total_minor: None,
        house_minor: 0,
    };
    for history in [vec![], vec![yesterday], vec![yesterday, gap]] {
        let shown = usize::from(!history.is_empty());
        missing.history = history;
        let future = answer(&missing);
        assert_eq!(future.status, FutureStatus::Unavailable);
        assert_eq!(future.blockers, [FutureBlocker::NoNetWorthToday]);
        assert_eq!((future.inputs, future.target), (None, None));
        assert!(future.likely.is_empty(), "no line from an older value");
        assert_eq!(future.history.len(), shown, "what was known is shown");
    }
}

#[test]
fn too_large_is_out_of_range() {
    let refused = Err(FutureError::OutOfRange);
    assert_eq!(grow(i128::from(i64::MAX), 1, 0, 1), refused, "past i64");
    assert_eq!(grow(i128::from(i64::MIN), -1, 0, 1), refused, "below i64");
    assert_eq!(grow(i128::MAX, i128::MAX, 500, 1), refused, "far past");
    assert_eq!(grow(i128::MIN, i128::MIN, 500, 0), refused, "at the start");
    assert_eq!(grow(0, i128::MAX, 0, 2), refused, "a saving far past");
    assert_eq!(grow(0, 0, i32::MAX, 1), refused, "no such growth");
    assert_eq!(grow(0, 0, i32::MIN, 1), refused, "no such growth");
    assert_eq!(grow(0, 0, 0, u32::MAX), refused, "beyond the horizon");
    for start in [i64::MAX, i64::MIN] {
        assert_eq!(
            compute_future(&input(start)),
            Err(FutureError::OutOfRange),
            "a line past i64"
        );
    }
    let mut house = input(0);
    house.history = vec![point(TODAY, i64::MAX, i64::MIN)];
    assert_eq!(compute_future(&house), Err(FutureError::OutOfRange));
    let mut growth = input(0);
    growth.settings.growth_bp = Some(i32::MIN);
    assert_eq!(compute_future(&growth), Err(FutureError::OutOfRange));
    let mut calendar = input(0);
    calendar.today = jiff::civil::Date::MAX;
    calendar.history = vec![point(calendar.today, 0, 0)];
    assert_eq!(compute_future(&calendar), Err(FutureError::OutOfRange));
}

#[test]
fn settings_are_validated() {
    let with = |target, growth_bp, saving| FutureSettings {
        target: Some(money(target, "USD")),
        growth_bp: Some(growth_bp),
        monthly_saving: Some(money(saving, "USD")),
        include_house: false,
    };
    let most = 1_000_000_000_000_000;
    assert_eq!(FutureSettings::default().validate(), Ok(()));
    assert_eq!(with(1, -500, -most).validate(), Ok(()), "the least");
    assert_eq!(with(most, 1_500, most).validate(), Ok(()), "the most");
    for target in [0, -1, most + 1, i64::MIN] {
        assert_eq!(
            with(target, 0, 0).validate(),
            Err(FutureSettingsError::TargetOutOfRange)
        );
    }
    for growth_bp in [-501, 1_501, i32::MIN] {
        assert_eq!(
            with(1, growth_bp, 0).validate(),
            Err(FutureSettingsError::GrowthOutOfRange)
        );
    }
    for saving in [-most - 1, most + 1, i64::MIN] {
        assert_eq!(
            with(1, 0, saving).validate(),
            Err(FutureSettingsError::SavingOutOfRange)
        );
    }
}
