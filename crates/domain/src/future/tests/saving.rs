//! Monthly saving from the last 12 complete months.

use jiff::civil::date;

use super::{TODAY, answer, currency, full_year, input, money, month, starting};
use crate::future::{
    FutureCaution, FutureError, FutureInputs, FutureStatus, SavingSource, compute_future,
    saving_window,
};
use crate::fx::{RateHistory, RateObservation};

fn averages(inputs: &FutureInputs) -> (i64, i64, i64, u8) {
    (
        inputs.monthly_income.minor_units,
        inputs.monthly_spending.minor_units,
        inputs.monthly_saving.minor_units,
        inputs.saving_months,
    )
}

#[test]
fn the_window_is_twelve_complete_months() {
    assert_eq!(
        saving_window(TODAY),
        Ok((date(2026, 1, 1), date(2027, 1, 1)))
    );
    assert_eq!(
        saving_window(date(2027, 3, 31)),
        Ok((date(2026, 3, 1), date(2027, 3, 1)))
    );
    assert_eq!(
        saving_window(date(0, 6, 1)),
        Err(FutureError::OutOfRange),
        "before the calendar's months"
    );
}

#[test]
fn saving_is_income_minus_spending_over_twelve_months() {
    let mut year = input(0);
    year.saving.lines = full_year(500_000, 420_000);
    // This month and the month before the window are no part of it.
    for on in [TODAY, date(2025, 12, 1)] {
        year.saving.lines.extend(month(on, "USD", 99_000_000, 0));
    }
    let future = answer(&year);
    let inputs = future.inputs.unwrap();
    assert_eq!(averages(&inputs), (500_000, 420_000, 80_000, 12));
    assert_eq!(inputs.saving_source, SavingSource::Data);
    assert_eq!(future.status, FutureStatus::Firm);
    assert_eq!(future.likely[1].value.currency, currency("USD"));
}

#[test]
fn a_month_with_nothing_still_counts_and_is_said() {
    let mut one = input(0);
    one.saving.lines = month(date(2026, 5, 1), "USD", 1_200, 600).to_vec();
    let future = answer(&one);
    assert_eq!(
        averages(&future.inputs.unwrap()),
        (100, 50, 50, 12),
        "spread over the year"
    );
    let empty = FutureCaution::MonthsWithoutTransactions { months: 11 };
    assert_eq!(future.cautions, [empty]);
}

#[test]
fn averages_round_half_away_from_zero() {
    let mut half = input(0);
    half.saving.lines = month(date(2026, 5, 1), "USD", 6, 18).to_vec();
    assert_eq!(
        averages(&answer(&half).inputs.unwrap()),
        (1, 2, -1, 12),
        "0.5, 1.5 and -1"
    );
    half.saving.lines = month(date(2026, 5, 1), "USD", 0, 6).to_vec();
    assert_eq!(averages(&answer(&half).inputs.unwrap()), (0, 1, -1, 12));
}

#[test]
fn saving_averages_the_months_there_are() {
    let mut young = starting(input(0), Some(date(2026, 8, 1)));
    young.saving.lines = (8..=12)
        .flat_map(|number| month(date(2026, number, 1), "USD", 500_000, 400_000))
        .collect();
    let future = answer(&young);
    assert_eq!(
        averages(&future.inputs.unwrap()),
        (500_000, 400_000, 100_000, 5)
    );
    assert_eq!(
        future.cautions,
        [FutureCaution::SavingFromFewerMonths { months: 5 }]
    );
    assert_eq!(future.status, FutureStatus::Provisional);
}

#[test]
fn a_partial_first_month_is_left_out() {
    let mut partial = starting(input(0), Some(date(2026, 11, 2)));
    // November holds a salary and only the end of its spending.
    partial.saving.lines = [
        month(date(2026, 11, 1), "USD", 500_000, 10_000),
        month(date(2026, 12, 1), "USD", 500_000, 450_000),
    ]
    .concat();
    assert_eq!(
        averages(&answer(&partial).inputs.unwrap()),
        (500_000, 450_000, 50_000, 1)
    );
}

#[test]
fn no_history_saves_nothing_with_a_caution() {
    for first in [None, Some(date(2026, 12, 2)), Some(date(2027, 1, 3))] {
        let mut none = starting(input(1_000), first);
        none.saving.lines.clear();
        let future = answer(&none);
        assert_eq!(averages(&future.inputs.unwrap()), (0, 0, 0, 0));
        assert_eq!(future.cautions, [FutureCaution::NoSavingHistory]);
        assert_eq!(future.status, FutureStatus::Provisional);
    }
}

#[test]
fn a_saving_set_needs_no_history() {
    let mut set = starting(input(1_000), None);
    set.settings.monthly_saving = Some(money(5_000, "USD"));
    let future = answer(&set);
    assert_eq!(future.cautions, [], "the lines rest on what was set");
    assert_eq!(future.inputs.unwrap().saving_months, 0, "and this says so");
}

#[test]
fn a_currency_without_a_rate_is_left_out() {
    let mut mixed = input(0);
    let on = date(2026, 4, 1);
    mixed.saving.lines = full_year(500_000, 400_000);
    mixed.saving.lines.extend(month(on, "EUR", 0, 120_000));
    mixed.saving.lines.extend(month(on, "GBP", 0, 0));
    let left_out = [FutureCaution::SavingCurrencyNotConverted {
        currency: currency("EUR"),
    }];
    let future = answer(&mixed);
    assert_eq!(
        averages(&future.inputs.unwrap()),
        (500_000, 400_000, 100_000, 12)
    );
    assert_eq!(future.cautions, left_out, "nothing in GBP is missed");
    assert_eq!(future.status, FutureStatus::Provisional);

    mixed.settings.monthly_saving = Some(money(5_000, "USD"));
    assert_eq!(
        answer(&mixed).cautions,
        left_out,
        "income and spending still lack it"
    );
}

#[test]
fn two_currencies_convert_at_today() {
    let mut mixed = input(0);
    let euros = month(date(2026, 4, 1), "EUR", 120_000, 240_000);
    mixed.saving.lines = full_year(500_000, 400_000);
    mixed.saving.lines.extend(euros);
    let observed = |on, text: &str| RateObservation {
        on,
        rate: text.parse().unwrap(),
    };
    mixed.rates.insert(
        currency("USD"),
        RateHistory::new(vec![
            observed(date(2026, 4, 1), "1.5"),
            observed(date(2027, 1, 14), "1.1"),
            observed(date(2027, 1, 16), "9"),
        ]),
    );
    // At 1.1: 1,200.00 EUR is 1,320.00 USD, 110.00 a month; 2,400.00 is 220.00 a month.
    let future = answer(&mixed);
    assert_eq!(
        averages(&future.inputs.unwrap()),
        (511_000, 422_000, 89_000, 12)
    );
    assert_eq!(future.status, FutureStatus::Firm);
}

#[test]
fn totals_too_large_are_refused() {
    let mut large = input(0);
    large.saving.lines = full_year(i64::MAX, 0);
    assert_eq!(compute_future(&large), Err(FutureError::OutOfRange));
    large.saving.lines = full_year(0, i64::MAX);
    assert_eq!(compute_future(&large), Err(FutureError::OutOfRange));
}
