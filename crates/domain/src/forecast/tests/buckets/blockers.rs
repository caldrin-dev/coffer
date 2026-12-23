//! A plan in a currency with no account of its own, in this month and in a past one.

use std::collections::BTreeSet;

use jiff::civil::{Date, date};

use super::super::{budget, cash, currency, eur, monthly, paid_on, usd};
use super::{LAST_OF_OCTOBER, TODAY, figures, gathered};
use crate::accounts::BelongsTo;
use crate::forecast::{
    AccountInput, Blocker, Buckets, BucketsInput, ForecastStatus, compute_buckets,
    compute_free_money,
};
use crate::ids::CategoryId;

/// Dollars in checking, and `euros` beside it: a budget of 400 euros, 250 of them spent in
/// October, asked on `as_of`. `closed_since` says whether `euros` was open when the month began.
fn with_euros(as_of: Date, euros: Option<AccountInput>, closed_since: bool) -> Buckets {
    let away = CategoryId::new();
    let mut input = gathered(
        as_of,
        vec![budget(monthly("Away", eur(400), date(2026, 10, 1), away))],
        &[paid_on(away, eur(250), date(2026, 10, 10))],
    );
    let since: BTreeSet<_> = euros
        .iter()
        .filter(|_| closed_since)
        .map(|account| account.id)
        .collect();
    input.forecast.accounts = vec![cash("Checking", usd(1_000))];
    input.forecast.accounts.extend(euros);
    let free_money = (as_of == TODAY).then(|| compute_free_money(&input.forecast).unwrap());
    compute_buckets(&BucketsInput {
        free_money,
        closed_since: since,
        ..input
    })
    .unwrap()
}

fn closed() -> AccountInput {
    AccountInput {
        closed: true,
        ..cash("Euros", eur(0))
    }
}

fn no_euro_account() -> Vec<Blocker> {
    vec![Blocker::NoCountedAccountInCurrency {
        currency: currency("EUR"),
    }]
}

/// What was spent on an account closed since still counts in October, so nothing is missing.
#[test]
fn a_past_month_keeps_a_currency_whose_account_closed_since() {
    for (case, euros) in [("open", cash("Euros", eur(0))), ("closed since", closed())] {
        let october = with_euros(LAST_OF_OCTOBER, Some(euros), true);
        assert_eq!(figures(&october, "Away"), [400, 250, 150, 0], "{case}");
        assert_eq!(october.blockers, [], "{case}");
        assert_eq!(october.status, ForecastStatus::Firm, "{case}");
    }
}

/// No account that counts held euros in October, so nothing says what was spent in them.
#[test]
fn a_past_month_blocks_a_currency_no_counted_account_was_open_in() {
    let flagged_out = AccountInput {
        include_in_forecast: false,
        ..closed()
    };
    let theirs = AccountInput {
        belongs_to: BelongsTo::SomeoneElse,
        ..closed()
    };
    for (case, euros, closed_since) in [
        ("none", None, false),
        ("closed before the month", Some(closed()), false),
        ("closed since, out of the forecast", Some(flagged_out), true),
        ("closed since, someone else's", Some(theirs), true),
    ] {
        let october = with_euros(LAST_OF_OCTOBER, euros, closed_since);
        assert_eq!(october.blockers, no_euro_account(), "{case}");
        assert_eq!(october.status, ForecastStatus::Provisional, "{case}");
    }
}

/// This month says what free money says: an account closed this month can't pay anything more.
#[test]
fn this_month_blocks_a_currency_whose_account_closed() {
    let november = with_euros(TODAY, Some(closed()), true);
    assert_eq!(november.blockers, no_euro_account());
    assert_eq!(november.status, ForecastStatus::Provisional);
}
