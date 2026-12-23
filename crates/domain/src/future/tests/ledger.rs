//! What each line means, by the accounts it is on. Each household takes in 5,000.00 a month and
//! spends 4,200.00, so 800.00 is saved but for what the case moves.

use jiff::civil::date;

use super::{TODAY, answer, currency, full_year, holding, id, input, line, money, point};
use crate::accounts::{AccountKind as K, BelongsTo};
use crate::future::{
    FutureCaution, FutureInput, FutureStatus, LinkedLeg, SavingAccount, SavingLine,
};
use crate::transactions::CategoryKind;

const OTHER: u128 = 2;

/// The household with one more account.
fn with(other: SavingAccount) -> FutureInput {
    let mut household = input(10_000_000);
    household.saving.lines = full_year(500_000, 420_000);
    household.saving.accounts.insert(id(OTHER), other);
    household
}

/// `minor` in each month, on `account`, linked with a leg on `other` if there is one.
fn monthly(
    minor: i64,
    filed: Option<CategoryKind>,
    account: u128,
    other: Option<u128>,
) -> impl Iterator<Item = SavingLine> {
    (1..=12).map(move |number| SavingLine {
        account: id(account),
        linked: other.map(|other| LinkedLeg {
            account: id(other),
            stands: true,
            difference_minor: 0,
            across: None,
        }),
        ..line(date(2026, number, 1), "USD", minor, filed)
    })
}

/// What goes to the house, to other accounts and into the saving, each month.
fn split(input: &FutureInput) -> [i64; 3] {
    let inputs = answer(input).inputs.unwrap();
    [
        inputs.monthly_to_house,
        inputs.monthly_to_uncounted,
        inputs.monthly_saving,
    ]
    .map(|amount| amount.minor_units)
}

#[test]
fn where_linked_money_goes_decides_whether_it_is_saved() {
    let loans = Some(FutureCaution::LoanPaymentsCountedAsSaved {
        monthly: money(200_000, "USD"),
    });
    for (to, left_out, counted) in [
        (K::Mortgage, ([200_000, 0, -120_000], None), loans),
        (K::Property, ([200_000, 0, -120_000], None), None),
        (K::Vehicle, ([200_000, 0, -120_000], None), None),
        (K::Loan, ([0, 0, 80_000], loans), loans),
        (K::OtherLiability, ([0, 0, 80_000], loans), loans),
        (K::Brokerage, ([0, 0, 80_000], None), None),
        (K::CreditCard, ([0, 0, 80_000], None), None),
    ] {
        let mut home = with(holding(to));
        let paid = monthly(-200_000, None, super::CHECKING, Some(OTHER));
        home.saving.lines.extend(paid);
        assert_eq!(split(&home), left_out.0, "{to:?}, no house");
        let said: Vec<_> = left_out.1.into_iter().collect();
        assert_eq!(answer(&home).cautions, said, "{to:?}, no house");

        home.settings.include_house = true;
        assert_eq!(split(&home), [0, 0, 80_000], "{to:?}, the house");
        let said: Vec<_> = counted.into_iter().collect();
        assert_eq!(answer(&home).cautions, said, "{to:?}, the house");
    }
}

#[test]
fn money_to_and_from_someone_else_crosses_the_edge() {
    let parents = |kind| SavingAccount {
        in_net_worth: false,
        belongs_to: BelongsTo::SomeoneElse,
        ..holding(kind)
    };
    let mut home = with(parents(K::Property));
    let given = monthly(-30_000, None, super::CHECKING, Some(OTHER));
    home.saving.lines.extend(given);
    assert_eq!(
        split(&home),
        [0, 30_000, 50_000],
        "not the household's house"
    );

    // What they give is new money, when it is filed as income.
    let mut home = with(parents(K::Checking));
    let income = Some(CategoryKind::Income);
    let gift = monthly(30_000, income, super::CHECKING, Some(OTHER));
    home.saving.lines.extend(gift);
    assert_eq!(split(&home), [0, 0, 110_000]);
    assert_eq!(answer(&home).status, FutureStatus::Firm);
}

#[test]
fn one_loan_paid_off_with_another_is_no_payment() {
    let mut home = with(holding(K::Loan));
    home.saving.accounts.insert(id(3), holding(K::Loan));
    let refinanced = monthly(-25_000_000, None, 3, Some(OTHER));
    home.saving.lines.extend(refinanced);
    assert_eq!(split(&home), [0, 0, 80_000]);
    assert_eq!(answer(&home).cautions, []);
}

#[test]
fn unlinked_transfers_even_out_only_within_a_month() {
    let transfer = Some(CategoryKind::Transfer);
    let mut home = with(holding(K::Savings));
    let out = monthly(-50_000, transfer, super::CHECKING, None);
    home.saving.lines.extend(out);
    let deposit = |number, minor| line(date(2026, number, 1), "USD", minor, transfer);
    let mut some = home.clone();
    let deposits = [deposit(6, 600_000), deposit(7, 20_000)];
    some.saving.lines.extend(deposits);
    // Ten months of 500.00, none in June and 300.00 in July: 5,300.00 ÷ 12 = 441.67.
    let said = FutureCaution::UnlinkedTransfers {
        monthly: money(44_167, "USD"),
    };
    assert_eq!(answer(&some).cautions, [said]);
    assert_eq!(split(&some), [0, 0, 80_000], "said, not subtracted");

    let mut even = home.clone();
    let back = monthly(50_000, transfer, OTHER, None);
    even.saving.lines.extend(back);
    assert_eq!(answer(&even).status, FutureStatus::Firm, "it evens out");

    // The same deposits explain nothing when they may be there twice.
    let said = FutureCaution::UnlinkedTransfers {
        monthly: money(50_000, "USD"),
    };
    for line in &mut even.saving.lines {
        line.possible_duplicate = line.account == id(OTHER);
    }
    assert_eq!(answer(&even).cautions, [said], "possible duplicates");
}

#[test]
fn one_loans_interest_says_nothing_of_anothers() {
    let mut home = with(holding(K::Loan));
    home.saving.accounts.insert(id(3), holding(K::Loan));
    let paid = monthly(-35_000, None, super::CHECKING, Some(OTHER));
    home.saving.lines.extend(paid);
    let expense = Some(CategoryKind::Expense);
    let interest = monthly(-20_000, expense, 3, None);
    home.saving.lines.extend(interest);
    assert_eq!(split(&home), [0, 0, 60_000], "the interest is spent");
    let said = FutureCaution::LoanPaymentsCountedAsSaved {
        monthly: money(35_000, "USD"),
    };
    assert_eq!(answer(&home).cautions, [said]);
}

/// What is said of 100.00 a month linked into an account closed since, with `more` on it.
fn left_after(kind: K, more: impl IntoIterator<Item = SavingLine>) -> Vec<FutureCaution> {
    let closed = SavingAccount {
        closed: true,
        ..holding(kind)
    };
    let mut home = with(closed);
    // Another one, emptied of what it held before, makes up for nothing.
    home.saving.accounts.insert(id(3), closed);
    let swept = monthly(-900_000, None, 3, Some(super::CHECKING));
    let paid = monthly(-10_000, None, super::CHECKING, Some(OTHER));
    let arrived = monthly(10_000, None, OTHER, Some(super::CHECKING));
    home.saving.lines.extend(swept.chain(paid).chain(arrived));
    home.saving.lines.extend(more);
    let inputs = answer(&home).inputs.unwrap();
    assert_eq!(inputs.monthly_to_house, money(0, "USD"));
    answer(&home).cautions
}

#[test]
fn only_what_a_closed_account_still_held_is_said() {
    let on_it = |month, minor, filed| SavingLine {
        account: id(OTHER),
        ..line(month, "USD", minor, filed)
    };
    let (june, this_month) = (date(2026, 6, 1), date(2027, 1, 1));
    let expense = Some(CategoryKind::Expense);
    let income = Some(CategoryKind::Income);
    let left = |minor| {
        vec![FutureCaution::MovedToClosedAccounts {
            monthly: money(minor, "USD"),
        }]
    };
    for (kind, more, said, case) in [
        (K::Brokerage, None, left(10_000), "never touched"),
        (K::Savings, None, left(10_000), "never touched"),
        (
            K::Brokerage,
            Some(on_it(june, -60_000, expense)),
            left(5_000),
            "half of it spent",
        ),
        (
            K::Brokerage,
            Some(on_it(june, -60_000, None)),
            left(10_000),
            "a trade",
        ),
        (
            K::Brokerage,
            Some(on_it(june, 60_000, income)),
            left(10_000),
            "a dividend",
        ),
        (
            K::Savings,
            Some(on_it(june, -60_000, None)),
            left(5_000),
            "half of it gone",
        ),
        (
            K::Savings,
            Some(on_it(this_month, -120_000, expense)),
            vec![],
            "emptied this month",
        ),
        (K::CreditCard, None, vec![], "a card paid off"),
    ] {
        assert_eq!(left_after(kind, more), said, "{kind:?}: {case}");
    }
}

/// Filed as transfers on both sides, they even out: only the closing says the money is gone.
#[test]
fn an_unlinked_transfer_into_a_closed_account_is_said() {
    let transfer = Some(CategoryKind::Transfer);
    for kind in [K::Brokerage, K::Savings] {
        let mut home = with(SavingAccount {
            closed: true,
            ..holding(kind)
        });
        let out = monthly(-50_000, transfer, super::CHECKING, None);
        let into = monthly(50_000, transfer, OTHER, None);
        home.saving.lines.extend(out.chain(into));
        let said = FutureCaution::MovedToClosedAccounts {
            monthly: money(50_000, "USD"),
        };
        assert_eq!(answer(&home).cautions, [said], "{kind:?}");
    }
}

#[test]
fn a_house_that_owes_more_than_its_worth_is_said() {
    let mut home = with(holding(K::Savings));
    home.settings.monthly_saving = Some(money(80_000, "USD"));
    home.history = vec![point(TODAY, -15_000_000, -25_000_000)];
    let future = answer(&home);
    assert_eq!(future.inputs.unwrap().start, money(10_000_000, "USD"));
    let owed = money(25_000_000, "USD");
    assert_eq!(
        future.cautions,
        [FutureCaution::HouseOwesMoreThanItsWorth { owed }],
        "whatever the saving is from"
    );
}

#[test]
fn transfers_without_a_rate_are_left_out_and_said() {
    let mut home = with(holding(K::Mortgage));
    let paid = monthly(-200_000, None, super::CHECKING, Some(OTHER)).map(|line| SavingLine {
        currency: currency("EUR"),
        ..line
    });
    home.saving.lines.extend(paid);
    let missed = FutureCaution::SavingCurrencyNotConverted {
        currency: currency("EUR"),
    };
    assert_eq!(answer(&home).cautions, [missed]);
    assert_eq!(split(&home), [0, 0, 80_000]);
}
