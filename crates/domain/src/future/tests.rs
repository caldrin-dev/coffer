//! Expected values are worked out by hand or with integers of any size outside this code,
//! never taken from the code under test. Amounts are in minor units.

use std::collections::BTreeMap;

use jiff::civil::{Date, date};
use uuid::Uuid;

use super::{
    Future, FutureInput, FutureSettings, HistoryPoint, SavingAccount, SavingLedger, SavingLine,
    compute_future,
};
use crate::accounts::{AccountKind, BelongsTo, default_liquidity};
use crate::fx::RateBook;
use crate::ids::AccountId;
use crate::money::{Currency, Money};
use crate::plan::CalendarMonth;
use crate::transactions::CategoryKind;

mod history;
mod ledger;
mod projection;
mod properties;
mod saving;

const TODAY: Date = date(2027, 1, 15);
/// The account every household has.
const CHECKING: u128 = 1;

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

fn id(number: u128) -> AccountId {
    AccountId::from_uuid(Uuid::from_u128(number))
}

/// A household's account that net worth counts, there since before the year averaged.
fn holding(kind: AccountKind) -> SavingAccount {
    SavingAccount {
        kind,
        liquidity: default_liquidity(kind),
        in_net_worth: true,
        belongs_to: BelongsTo::Household,
        closed: false,
        first_on: Some(date(2025, 6, 10)),
    }
}

/// What moved on checking in the month `on` is in, filed as `filed`.
fn line(on: Date, code: &str, minor: i64, filed: Option<CategoryKind>) -> SavingLine {
    SavingLine {
        month: CalendarMonth::of(on).unwrap(),
        currency: currency(code),
        account: id(CHECKING),
        minor,
        filed,
        linked: None,
        removed: false,
        revised: false,
        possible_duplicate: false,
    }
}

/// Income and spending on checking.
fn month(on: Date, code: &str, income_minor: i64, spending_minor: i64) -> [SavingLine; 2] {
    [
        line(on, code, income_minor, Some(CategoryKind::Income)),
        line(on, code, -spending_minor, Some(CategoryKind::Expense)),
    ]
}

/// The 12 complete months before [`TODAY`], each with the same income and spending in USD.
fn full_year(income_minor: i64, spending_minor: i64) -> Vec<SavingLine> {
    (1..=12)
        .flat_map(|number| month(date(2026, number, 1), "USD", income_minor, spending_minor))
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
        saving: SavingLedger {
            accounts: BTreeMap::from([(id(CHECKING), holding(AccountKind::Checking))]),
            lines: full_year(0, 0),
            ..SavingLedger::default()
        },
        rates: RateBook::default(),
    }
}

/// `household`, whose first transaction was on `first_on`.
fn starting(mut household: FutureInput, first_on: Option<Date>) -> FutureInput {
    for account in household.saving.accounts.values_mut() {
        account.first_on = first_on;
    }
    household
}

fn answer(input: &FutureInput) -> Future {
    compute_future(input).unwrap()
}
