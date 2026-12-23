//! The made-up ledger holds together by itself, before any of it reaches the server.

use std::collections::BTreeMap;

use jiff::civil::Weekday;

use super::model::{Acct, Filing, Household, LATE_RULE, OPENING_DAY, RULES, TODAY};
use super::simulate::{CAR_QUARTER, HOUSE_QUARTER, MARKET, household, month_index};

#[test]
fn the_household_is_the_same_every_time_and_its_numbers_hold() {
    let home = household();
    let again = household();
    assert_eq!(home.closing, again.closing);
    assert_eq!(
        format!("{:?}", home.entries),
        format!("{:?}", again.entries)
    );

    let posted = home.posted_by(TODAY).count();
    assert!(posted >= 5_000, "only {posted} transactions");
    every_balance_is_its_history(&home);
    growth_follows_its_path(&home);
    cards_are_paid_what_their_statement_says(&home);
    cash_stays_plausible(&home);
    dinners_are_heavier_at_weekends(&home);
    rules_file_what_they_should(&home);
}

/// Opening balance, plus every entry, plus stated growth, is each day's balance.
fn every_balance_is_its_history(home: &Household) {
    for account in Acct::ALL {
        let mut changes = BTreeMap::new();
        for entry in home.posted_by(TODAY).filter(|e| e.account == account) {
            *changes.entry(entry.posted).or_insert(0) += entry.amount;
            assert_ne!(entry.amount, 0);
            if entry.filing != Filing::Nobody {
                let parts: i64 = entry.parts.iter().map(|(_, part)| part).sum();
                assert_eq!(parts, entry.amount, "{entry:?}");
            }
        }
        for growth in home.growth.iter().filter(|g| g.account == account) {
            *changes.entry(growth.on).or_insert(0) += growth.amount;
        }
        let mut balance = account.opening();
        for (&(_, day), &closing) in home
            .closing
            .range((account, OPENING_DAY)..=(account, TODAY))
        {
            balance += changes.get(&day).copied().unwrap_or(0);
            assert_eq!(balance, closing, "{account:?} on {day}");
        }
    }
}

fn growth_follows_its_path(home: &Household) {
    for growth in &home.growth {
        let rate = match growth.account {
            Acct::House => HOUSE_QUARTER,
            Acct::Car => CAR_QUARTER,
            _ => MARKET[month_index(growth.on)],
        };
        let before = home.balance(growth.account, growth.on) - growth.amount;
        assert_eq!(growth.amount, before * rate / 10_000, "{growth:?}");
    }
}

fn cards_are_paid_what_their_statement_says(home: &Household) {
    assert!(home.statements.len() >= 70);
    for statement in &home.statements {
        let owed = home.balance(statement.card, statement.closed_on);
        let paid = &home.entries[statement.paid_by];
        assert_eq!(paid.amount, owed, "{statement:?}");
        let received = &home.entries[paid.arrives_as.unwrap()];
        assert_eq!((received.account, received.amount), (statement.card, -owed));
    }
}

fn cash_stays_plausible(home: &Household) {
    let of = |account| {
        let days = home
            .closing
            .range((account, OPENING_DAY)..=(account, TODAY));
        days.map(|(_, balance)| *balance)
    };
    assert!(of(Acct::Checking).min().unwrap() > 0, "never overdrawn");
    assert!(of(Acct::Checking).max().unwrap() < 2_500_000);
    assert!(of(Acct::Savings).min().unwrap() > 0);
    assert!(of(Acct::Euros).min().unwrap() > 0);
    for card in [Acct::BlueCard, Acct::GreenCard] {
        assert!(
            of(card).min().unwrap() > -900_000,
            "{card:?} never runs away"
        );
    }
    let worth = |day| -> i64 {
        let ours = Acct::ALL
            .into_iter()
            .filter(|a| a.ours() && *a != Acct::Euros);
        ours.map(|account| home.balance(account, day)).sum()
    };
    let (start, end) = (worth(OPENING_DAY), worth(TODAY));
    assert!(
        end > start * 115 / 100 && end < start * 2,
        "net worth went from {start} to {end}"
    );
}

fn dinners_are_heavier_at_weekends(home: &Household) {
    let tables = ["HARBOR TABLE", "OLIVE AND FIG", "TACO GARDEN"];
    let mut days = BTreeMap::new();
    for entry in &home.entries {
        if tables.iter().any(|table| entry.text.contains(table)) {
            let weekend = matches!(
                entry.made.weekday(),
                Weekday::Friday | Weekday::Saturday | Weekday::Sunday
            );
            *days.entry(weekend).or_insert(0) += 1;
        }
    }
    assert!(days[&true] > 2 * days[&false], "{days:?}");
}

/// What the ledger says a rule files is what the text of exactly one rule matches.
fn rules_file_what_they_should(home: &Household) {
    for entry in &home.entries {
        let matching: Vec<_> = RULES
            .iter()
            .chain([&LATE_RULE])
            .filter(|(text, _)| entry.text.contains(text))
            .map(|(_, cat)| *cat)
            .collect();
        let expected: Vec<_> = match entry.filing {
            Filing::Rule => entry.parts.iter().map(|(cat, _)| *cat).collect(),
            Filing::Hand | Filing::Nobody => Vec::new(),
        };
        assert_eq!(matching, expected, "{entry:?}");
    }
}
