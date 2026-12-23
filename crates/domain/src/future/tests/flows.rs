//! Where a year's transfers went, and what the saving can't tell. Each household takes in
//! 5,000.00 a month and spends 4,200.00, so 800.00 is saved but for what the case moves.

use jiff::civil::date;

use super::{TODAY, answer, currency, full_year, input, money, month, point};
use crate::accounts::{AccountKind, LiquidityClass, default_liquidity};
use crate::future::{
    AccountNet, AccountSort, FutureCaution, FutureInput, FutureStatus, TransferOut, UnlinkedIn,
};
use crate::plan::CalendarMonth;

fn sort(kind: AccountKind) -> AccountSort {
    AccountSort {
        kind,
        liquidity: default_liquidity(kind),
        in_net_worth: true,
    }
}

fn uncounted(kind: AccountKind) -> AccountSort {
    AccountSort {
        in_net_worth: false,
        ..sort(kind)
    }
}

fn of(number: i8) -> CalendarMonth {
    CalendarMonth::of(date(2026, number, 1)).unwrap()
}

fn household() -> FutureInput {
    let mut household = input(10_000_000);
    household.saving_months = full_year(500_000, 420_000);
    household
}

/// `minor` a month from `from` to `to`, `unexplained_minor` of it arriving nowhere known.
fn each_month(
    from: AccountSort,
    to: Option<AccountSort>,
    minor: i64,
    unexplained_minor: i64,
) -> Vec<TransferOut> {
    (1..=12)
        .map(|number| TransferOut {
            month: of(number),
            currency: currency("USD"),
            from,
            to,
            minor,
            unexplained_minor,
        })
        .collect()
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
fn where_money_goes_decides_whether_it_is_saved() {
    use AccountKind as K;
    let loans = Some(FutureCaution::LoanPaymentsCountedAsSaved {
        monthly: money(200_000, "USD"),
    });
    for (to, left_out, counted) in [
        (sort(K::Mortgage), ([200_000, 0, -120_000], None), loans),
        (sort(K::Property), ([200_000, 0, -120_000], None), None),
        (sort(K::Vehicle), ([200_000, 0, -120_000], None), None),
        (sort(K::Loan), ([0, 0, 80_000], loans), loans),
        (sort(K::OtherLiability), ([0, 0, 80_000], loans), loans),
        (sort(K::Brokerage), ([0, 0, 80_000], None), None),
        (sort(K::CreditCard), ([0, 0, 80_000], None), None),
    ] {
        let mut home = household();
        home.flows.out = each_month(sort(K::Checking), Some(to), 200_000, 0);
        assert_eq!(split(&home), left_out.0, "{:?}, no house", to.kind);
        let said: Vec<_> = left_out.1.into_iter().collect();
        assert_eq!(answer(&home).cautions, said, "{:?}, no house", to.kind);

        home.settings.include_house = true;
        assert_eq!(split(&home), [0, 0, 80_000], "{:?}, the house", to.kind);
        let said: Vec<_> = counted.into_iter().collect();
        assert_eq!(answer(&home).cautions, said, "{:?}, the house", to.kind);
    }
}

#[test]
fn an_account_net_worth_leaves_out_keeps_nothing_saved() {
    use AccountKind as K;
    let mut home = household();
    home.flows.out = each_month(
        sort(K::Checking),
        Some(uncounted(K::Education)),
        30_000,
        5_000,
    );
    assert_eq!(split(&home), [0, 30_000, 50_000]);
    assert_eq!(answer(&home).status, FutureStatus::Firm);

    // A home net worth doesn't count is the house until the house counts.
    home.flows.out = each_month(sort(K::Checking), Some(uncounted(K::Property)), 30_000, 0);
    assert_eq!(split(&home), [30_000, 0, 50_000]);
    home.settings.include_house = true;
    assert_eq!(split(&home), [0, 30_000, 50_000]);

    // What leaves an account the lines don't start from takes nothing from them.
    home.flows.out = each_month(uncounted(K::Checking), Some(uncounted(K::Loan)), 30_000, 0);
    assert_eq!(split(&home), [0, 0, 80_000]);
    assert_eq!(answer(&home).cautions, []);
}

#[test]
fn one_loan_paid_off_with_another_is_no_payment() {
    let mut home = household();
    home.settings.include_house = true;
    let (old, new) = (sort(AccountKind::Mortgage), sort(AccountKind::Mortgage));
    home.flows.out = each_month(new, Some(old), 25_000_000, 0);
    assert_eq!(answer(&home).cautions, []);
}

#[test]
fn unlinked_transfers_even_out_only_within_a_month() {
    let mut home = household();
    let checking = sort(AccountKind::Checking);
    home.flows.out = each_month(checking, None, 50_000, 50_000);
    let deposit = |number, minor| UnlinkedIn {
        month: of(number),
        currency: currency("USD"),
        minor,
    };
    home.flows.unlinked_in = vec![deposit(6, 600_000), deposit(7, 20_000)];
    // Ten months of 500.00, none in June and 300.00 in July: 5,300.00 ÷ 12 = 441.67.
    let said = FutureCaution::UnlinkedTransfers {
        monthly: money(44_167, "USD"),
    };
    assert_eq!(answer(&home).cautions, [said]);
    assert_eq!(split(&home), [0, 0, 80_000], "said, not subtracted");

    home.flows.unlinked_in = (1..=12).map(|number| deposit(number, 50_000)).collect();
    assert_eq!(answer(&home).status, FutureStatus::Firm, "it evens out");
}

#[test]
fn charges_left_out_and_income_twice_are_said() {
    let mut home = household();
    let mut may = month(date(2026, 5, 1), "USD", 0, 0);
    may.spending_left_out_minor = 120_000;
    may.duplicate_income_minor = 60_000;
    home.saving_months.push(may);
    let cautions = [
        FutureCaution::SpendingLeftOut {
            monthly: money(10_000, "USD"),
        },
        FutureCaution::PossibleDuplicateIncome {
            monthly: money(5_000, "USD"),
        },
    ];
    assert_eq!(answer(&home).cautions, cautions);

    home.settings.monthly_saving = Some(money(80_000, "USD"));
    assert_eq!(answer(&home).cautions, [], "the data isn't used");
}

#[test]
fn each_account_left_out_is_looked_at_on_its_own() {
    let mut home = household();
    let net = |kind, net_minor| AccountNet {
        month: of(3),
        currency: currency("USD"),
        account: uncounted(kind),
        net_minor,
    };
    // What one spent doesn't hide what the other kept.
    home.flows.accounts = vec![
        net(AccountKind::Checking, 120_000),
        net(AccountKind::CreditCard, -500_000),
        AccountNet {
            account: sort(AccountKind::Savings),
            ..net(AccountKind::Savings, 900_000)
        },
    ];
    let said = FutureCaution::SavedOutsideNetWorth {
        monthly: money(10_000, "USD"),
    };
    assert_eq!(answer(&home).cautions, [said]);
}

#[test]
fn a_house_that_owes_more_than_its_worth_is_said() {
    let mut home = household();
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
fn transfers_without_a_rate_or_outside_the_months_are_left_out() {
    let mut home = household();
    let checking = sort(AccountKind::Checking);
    let mortgage = Some(AccountSort {
        liquidity: LiquidityClass::ShortTermLiability,
        ..sort(AccountKind::Mortgage)
    });
    home.flows.out = each_month(checking, mortgage, 200_000, 0);
    home.first_transaction = Some(date(2026, 7, 1));
    home.flows.out[0].minor = i64::MAX;
    assert_eq!(
        split(&home),
        [200_000, 0, -120_000],
        "January isn't counted"
    );

    for row in &mut home.flows.out {
        row.currency = currency("EUR");
    }
    let future = answer(&home);
    let missed = FutureCaution::SavingCurrencyNotConverted {
        currency: currency("EUR"),
    };
    assert!(future.cautions.contains(&missed), "no rate for it");
    assert_eq!(split(&home), [0, 0, 80_000]);
}
