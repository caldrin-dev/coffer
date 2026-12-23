//! Expected values are worked out by hand or with integers of any size outside this code,
//! never taken from the code under test. Amounts are in minor units.

use jiff::civil::{Date, date};

use super::{
    Future, FutureInput, FutureSettings, HistoryPoint, SavingFlows, SavingMonth, compute_future,
};
use crate::fx::RateBook;
use crate::money::{Currency, Money};
use crate::plan::CalendarMonth;

mod flows;
mod projection;
mod properties;
mod saving;

const TODAY: Date = date(2027, 1, 15);

fn currency(code: &str) -> Currency {
    Currency::parse(code).unwrap()
}

fn money(minor_units: i64, code: &str) -> Money {
    Money {
        minor_units,
        currency: currency(code),
    }
}

fn point(on: Date, total_minor: i64, house_minor: i64) -> HistoryPoint {
    HistoryPoint {
        on,
        total_minor: Some(total_minor),
        house_minor,
    }
}

fn month(on: Date, code: &str, income_minor: i64, spending_minor: i64) -> SavingMonth {
    SavingMonth {
        month: CalendarMonth::of(on).unwrap(),
        currency: currency(code),
        income_minor,
        spending_minor,
        spending_left_out_minor: 0,
        duplicate_income_minor: 0,
    }
}

/// The 12 complete months before [`TODAY`], each with the same income and spending in USD.
fn full_year(income_minor: i64, spending_minor: i64) -> Vec<SavingMonth> {
    (1..=12)
        .map(|number| month(date(2026, number, 1), "USD", income_minor, spending_minor))
        .collect()
}

/// A household in USD worth `start` today, with a year of data saving nothing.
fn input(start: i64) -> FutureInput {
    FutureInput {
        today: TODAY,
        display: Some(currency("USD")),
        settings: FutureSettings::default(),
        history: vec![point(TODAY, start, 0)],
        net_worth_provisional: false,
        saving_months: full_year(0, 0),
        flows: SavingFlows::default(),
        first_transaction: Some(date(2025, 6, 10)),
        rates: RateBook::default(),
    }
}

fn answer(input: &FutureInput) -> Future {
    compute_future(input).unwrap()
}
