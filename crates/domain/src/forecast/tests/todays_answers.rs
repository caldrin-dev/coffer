//! What today's builder says of each bill beside its state: what closed it, which dates are from
//! before the history, and what bills take of each payment. The stored bills say the same in step 9
//! of the bill matching design, so its readers move to these first.

use std::collections::BTreeMap;

use jiff::civil::date;
use proptest::test_runner::TestCaseError;
use proptest::{prop_assert, prop_assert_eq, proptest};

use super::properties::input;
use super::{household, one_off, paid_on, usd};
use crate::bills::{BeforeHistory, Bills, BudgetsOf, ClosedBy, TakenFromBudgets};
use crate::forecast::reduction::reduce;
use crate::forecast::{CategorySpent, ForecastInput, SpentTransaction, months_after};
use crate::ids::CategoryId;
use crate::plan::CalendarMonth;

/// The bills of `input`, whose month spent what its transactions say.
fn answers(input: &ForecastInput) -> Bills {
    let month = CalendarMonth::of(input.as_of);
    let of_month = input.spent_transactions.iter();
    let of_month = of_month
        .filter(|row| row.posted_on <= input.as_of && CalendarMonth::of(row.posted_on) == month);
    let spent = of_month.map(|row| CategorySpent {
        category: row.category,
        currency: row.currency,
        spent_minor: row.spent_minor,
    });
    let input = ForecastInput {
        category_spent: spent.collect(),
        ..input.clone()
    };
    let end_exclusive = months_after(input.as_of, input.horizon_months);
    let reduction = reduce(&input, end_exclusive, input.as_of);
    reduction.unwrap().answers
}

/// What `taken` says of each payment is no more than its row has, and adds up to what it says of the
/// budgets where no settled bill decided that.
pub(super) fn payments_add_up(
    taken: &TakenFromBudgets,
    rows: &[SpentTransaction],
) -> Result<(), TestCaseError> {
    let mut sums: BTreeMap<BudgetsOf, i128> = BTreeMap::new();
    for one in taken.payments() {
        let mut rows = rows.iter();
        let row =
            rows.find(|row| (row.transaction, row.category) == (one.transaction, one.category));
        let row = row.unwrap();
        prop_assert_eq!(one.posted_on, row.posted_on);
        let minor = i128::from(one.amount.minor_units);
        prop_assert!((1..=i128::from(row.spent_minor)).contains(&minor));
        let budgets = BudgetsOf {
            month: CalendarMonth::of(one.posted_on).unwrap(),
            category: one.category,
            currency: row.currency,
        };
        *sums.entry(budgets).or_default() += minor;
    }
    for (budgets, taken) in taken.iter().filter(|(_, taken)| !taken.is_assumed) {
        let of_payments = sums.remove(&budgets).unwrap_or(0);
        prop_assert_eq!(taken.in_the_forecast, of_payments);
    }
    // Nothing is taken of budgets that it says nothing of.
    prop_assert!(sums.keys().all(|budgets| taken.of(*budgets).is_assumed));
    Ok(())
}

/// 95 paid a bill of 100, which today's rules take for all of it, since no budget is in its
/// category. Whoever asks is told that payments closed it.
#[test]
fn a_payment_that_fits_closes_its_bill() {
    let category = CategoryId::new();
    let on = date(2026, 10, 28);
    let input = ForecastInput {
        items: vec![one_off("Bill", usd(100), on, category)],
        spent_transactions: vec![paid_on(category, usd(95), on)],
        today: date(2026, 10, 31),
        as_of: date(2026, 10, 31),
        ..household()
    };
    let answers = answers(&input);
    let bill = answers.iter().next().unwrap();
    assert_eq!(bill.closed_by, Some(ClosedBy::FullPayment));
    assert_eq!(bill.paid_minor, 95);
    assert!(bill.is_closed_by_payments(None));
}

proptest! {
    #[test]
    fn what_bills_take_of_payments_adds_up(input in input()) {
        payments_add_up(answers(&input).taken(), &input.spent_transactions)?;
    }

    #[test]
    fn the_dates_from_before_the_history_are_those_marked_so(input in input()) {
        let answers = answers(&input);
        let marked = answers.iter().filter(|bill| bill.by_todays_rules.before_history);
        let marked: Vec<_> = marked
            .map(|bill| BeforeHistory { bill: bill.id, amount: bill.amount })
            .collect();
        prop_assert_eq!(answers.before_history(), marked);
    }

    #[test]
    fn what_closed_a_bill_is_never_contradicted(input in input()) {
        for bill in answers(&input).iter() {
            let by_payments = matches!(
                bill.closed_by,
                Some(ClosedBy::FullPayment | ClosedBy::ApproximatePayment)
            );
            prop_assert_eq!(bill.is_closed_by_payments(None), by_payments);
        }
    }
}
