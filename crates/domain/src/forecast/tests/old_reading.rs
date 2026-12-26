//! With the bills of today's builder, reading each bill answers what the readers answered before
//! they did (bill matching design §14): every date cost the plan's amount, and a bill with a payment
//! was paid. That old way of reading is kept here, for each place that changed, and compared on any
//! household. What is worked out from those places didn't change.

use jiff::civil::Date;
use proptest::test_runner::TestCaseError;
use proptest::{prop_assert_eq, proptest};

use super::properties::input;
use crate::bills::Bill;
use crate::forecast::bills_paid::{largest_payment, occurrences_paid};
use crate::forecast::covers::{Figures, Moves};
use crate::forecast::lines::still_needed;
use crate::forecast::reduction::{
    ItemAdjustment, Reduction, counts_from, is_stored_budget, reduce, reduce_with,
};
use crate::forecast::{
    ForecastInput, ItemInput, LineSource, MonthsInput, RefundsUndo, coming_through, compute_coming,
    compute_forecast, months_after, record_months,
};
use crate::ids::TransactionId;
use crate::plan::{CalendarMonth, PlanSchedule, SettlementKind};

fn amount(item: &ItemInput) -> i128 {
    i128::from(item.amount.minor_units)
}

/// The dates that still count.
fn old_dates(item: &ItemInput, adjustment: &ItemAdjustment, as_of: Date, until: Date) -> Vec<Date> {
    let mut dates = item.occurrences(counts_from(item, as_of), until);
    dates.retain(|&on| {
        !adjustment.is_settled(on) && adjustment.paid_ahead.binary_search(&on).is_err()
    });
    dates
}

/// The payment that paid `bill`, with what it paid and how far that is from the plan: any payment
/// of it did.
fn old_payment(item: &ItemInput, bill: &Bill) -> Option<(TransactionId, i128, i128)> {
    let first = bill.paid_by.first()?;
    let paid = bill.paid_by.iter().map(|one| i128::from(one.amount_minor));
    let paid: i128 = paid.sum();
    Some((first.transaction, paid, paid - amount(item)))
}

/// What a bill or a one-off planned, spent, has left, is over by and saved in `month`.
fn old_figures(item: &ItemInput, adjustment: &ItemAdjustment, month: CalendarMonth) -> [i128; 5] {
    let planned = amount(item);
    let mut sums = [0; 5];
    for on in item.occurrences_in(month) {
        let bill = adjustment.bill_on(on);
        let settled = bill.and_then(Bill::closed_by_word);
        let paid = bill.and_then(|bill| old_payment(item, bill));
        let of_date = match (settled, paid) {
            (Some(SettlementKind::Paid), _) => [planned, planned, 0, 0, 0],
            (Some(SettlementKind::Skipped), _) => [planned, 0, 0, 0, planned],
            (None, Some((_, paid, _))) => [
                planned,
                paid,
                0,
                (paid - planned).max(0),
                (planned - paid).max(0),
            ],
            (None, None) => [planned, 0, planned, 0, 0],
        };
        for (sum, minor) in sums.iter_mut().zip(of_date) {
            *sum += minor;
        }
    }
    sums
}

/// Every item's need by several days, and its figures, payments and costs in `as_of`'s month.
fn reads_as_before(input: &ForecastInput, reduction: &Reduction) -> Result<(), TestCaseError> {
    let as_of = input.as_of;
    let month = CalendarMonth::of(as_of).unwrap();
    for (item, adjustment) in input.items.iter().zip(&reduction.by_item) {
        if matches!(item.schedule, PlanSchedule::Goal { .. }) {
            continue;
        }
        for months in [1, input.horizon_months] {
            let until = months_after(as_of, months);
            let need = still_needed(item, adjustment, as_of, until).unwrap();
            let dates = old_dates(item, adjustment, as_of, until);
            let gross = amount(item) * i128::try_from(dates.len()).unwrap();
            let of_each = need.dates.iter().map(|due| (due.on, due.needed));
            let old: Vec<_> = dates.into_iter().map(|on| (on, amount(item))).collect();
            prop_assert_eq!(of_each.collect::<Vec<_>>(), old);
            let needed = gross - adjustment.reduced_by + adjustment.unpaid + adjustment.covered;
            prop_assert_eq!((need.gross, need.needed), (gross, needed));
        }
        for on in item.occurrences_in(month) {
            prop_assert_eq!(adjustment.cost_on(item, on), Some(amount(item)));
        }
        if is_stored_budget(item) {
            continue;
        }

        let [planned, spent, left, over, saved] = old_figures(item, adjustment, month);
        let figures = Figures::of_payments(item, adjustment, month);
        let read = [figures.planned, figures.spent, figures.left, figures.over];
        prop_assert_eq!(read, [planned, spent, left, over]);
        // Giving more than all it has shows what it saved.
        let gave = left + saved + 1;
        let after = figures.after(&Moves {
            out_of: gave,
            ..Moves::default()
        });
        prop_assert_eq!(after.over, over + 1);

        for one in &adjustment.payments {
            // Income has no bill.
            let Some(bill) = adjustment.bill_on(one.on) else {
                continue;
            };
            let paid_by = one.paid_by.map(|paid| {
                let (amount, difference) = (paid.amount, paid.difference);
                (
                    paid.transaction,
                    i128::from(amount.minor_units),
                    i128::from(difference.minor_units),
                )
            });
            prop_assert_eq!(paid_by, old_payment(item, bill));
        }
        let bills = occurrences_paid(item, adjustment, month).filter_map(|one| one.bill);
        for bill in bills.filter(|bill| bill.closed_by_word().is_none()) {
            let named = largest_payment(bill).map(|one| {
                let paid = i128::from(bill.paid_minor);
                let differs = paid - i128::from(bill.amount.minor_units);
                (one.transaction, paid, differs)
            });
            prop_assert_eq!(named, old_payment(item, bill));
        }
    }
    Ok(())
}

proptest! {
    #[test]
    fn each_date_reads_as_before(input in input()) {
        let until = months_after(input.as_of, input.horizon_months);
        reads_as_before(&input, &reduce(&input, until, input.as_of).unwrap())?;
    }

    /// The same on the last day of the month before, which is closed.
    #[test]
    fn each_date_of_a_closed_month_reads_as_before(input in input()) {
        let last = input.as_of.first_of_month().yesterday().unwrap();
        let closed = CalendarMonth::of(last).unwrap();
        let record = record_months(MonthsInput {
            today: input.as_of,
            from: closed,
            through: closed,
            items: input.items.clone(),
            spent_transactions: input.spent_transactions.clone(),
            refunds: RefundsUndo::ItsMonth,
            this_month: Some(input.clone()),
        })
        .unwrap();
        let input = ForecastInput { today: input.as_of, as_of: last, ..input };
        let until = months_after(last, input.horizon_months);
        let reduction = reduce_with(&input, until, last, Some(&record)).unwrap();
        reads_as_before(&input, &reduction)?;
    }

    /// What is coming, and what was settled, at the plan's amounts.
    #[test]
    fn what_is_coming_and_settled_reads_as_before(input in input()) {
        let as_of = input.as_of;
        let through = coming_through(as_of);
        let until = through.tomorrow().unwrap();
        let coming = compute_coming(&input, through).unwrap();
        let mut read: Vec<_> = coming
            .dates
            .iter()
            .map(|one| (one.on, one.item, one.amount, one.is_late, one.still_due))
            .collect();
        let mut old = Vec::new();
        let reduction = reduce(&input, until, as_of).unwrap();
        for (item, adjustment) in input.items.iter().zip(&reduction.by_item) {
            let LineSource::PlannedItem { id } = item.source else { continue };
            if is_stored_budget(item) {
                continue;
            }
            let late = adjustment.payments.iter().filter(|one| {
                one.on < as_of && one.paid_by.is_none() && !one.before_history
            });
            old.extend(late.map(|one| (one.on, id, item.amount, true, item.amount)));
            let dates = old_dates(item, adjustment, as_of, until).into_iter();
            old.extend(dates.map(|on| (on, id, item.amount, false, item.amount)));
        }
        read.sort_by_key(|one| (one.0, one.1));
        old.sort_by_key(|one| (one.0, one.1));
        prop_assert_eq!(read, old);

        for settled in compute_forecast(&input).unwrap().settled {
            let mut items = input.items.iter();
            let item = items.find(|item| item.source == settled.source).unwrap();
            let planned = amount(item) * i128::from(settled.occurrences);
            prop_assert_eq!(i128::from(settled.amount.minor_units), planned);
        }
    }
}
