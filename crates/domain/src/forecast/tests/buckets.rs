//! A month's buckets, worked by hand from the dates and amounts here: the household the tests
//! share, and what each month's bills and versions give.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::{Date, date};

use super::{budget, every, household, inflow, monthly, one_off, paid_on, usd};
use crate::forecast::{
    Bucket, BucketKind, Buckets, BucketsInput, CategorySpent, ForecastInput, ItemInput,
    MonthsInput, MonthsRecord, ReceivedTransaction, RefundsUndo, SpentTransaction, compute_buckets,
    compute_free_money, long_budgets, record_months,
};
use crate::ids::{CategoryId, TransactionId};
use crate::money::Currency;
use crate::plan::{CalendarMonth, IntervalUnit, MonthSpan, PlanTier, SettlementKind};

mod agreement;
mod answer;
mod bills;
mod blockers;
mod budgets;
mod closed_months;
mod covers;
mod needs_a_look;
mod shared_category;
mod shares_agree;

const TODAY: Date = date(2026, 11, 10);
const LAST_OF_OCTOBER: Date = date(2026, 10, 31);

fn month(of: Date) -> CalendarMonth {
    CalendarMonth::of(of).unwrap()
}

/// What `rows` spent from `from` through `through`.
fn spent_in(rows: &[SpentTransaction], from: Date, through: Date) -> Vec<CategorySpent> {
    let mut spent: BTreeMap<(CategoryId, Currency), i64> = BTreeMap::new();
    for row in rows
        .iter()
        .filter(|row| (from..=through).contains(&row.posted_on))
    {
        *spent.entry((row.category, row.currency)).or_default() += row.spent_minor;
    }
    spent
        .into_iter()
        .map(|((category, currency), spent_minor)| CategorySpent {
            category,
            currency,
            spent_minor,
        })
        .collect()
}

/// `rows` posted by `day`.
fn posted_by(rows: &[SpentTransaction], day: Date) -> Vec<SpentTransaction> {
    let posted = rows.iter().filter(|row| row.posted_on <= day);
    posted.copied().collect()
}

/// The record of the months `from` to `through`, of the plan and household in `forecast`.
fn recorded(
    from: CalendarMonth,
    through: CalendarMonth,
    forecast: &ForecastInput,
    rows: &[SpentTransaction],
) -> MonthsRecord {
    record_months(MonthsInput {
        today: TODAY,
        from,
        through,
        items: forecast.items.clone(),
        spent_transactions: rows.to_vec(),
        refunds: RefundsUndo::ItsMonth,
        this_month: Some(ForecastInput {
            as_of: TODAY,
            category_spent: spent_in(rows, TODAY.first_of_month(), TODAY),
            spent_transactions: posted_by(rows, TODAY),
            ..forecast.clone()
        }),
    })
    .unwrap()
}

/// Planned income is no bucket, so pay that arrived early changes none of them (spec §8.9 R9d).
#[test]
fn pay_that_arrived_early_changes_no_bucket() {
    let pay = CategoryId::new();
    let friday = date(2026, 11, 13);
    let items = vec![
        inflow(monthly("Salary", usd(400_000), friday, pay)),
        monthly("Rent", usd(100_000), friday, CategoryId::new()),
    ];
    let mut paid = gathered(TODAY, items, &[]);
    let before = compute_buckets(&paid).unwrap();
    paid.forecast.received_transactions = vec![ReceivedTransaction {
        transaction: TransactionId::new(),
        category: pay,
        currency: usd(0).currency,
        posted_on: TODAY,
        received_minor: 400_000,
        possible_duplicate: false,
    }];
    assert!(
        compute_buckets(&paid).unwrap() == before,
        "the same buckets"
    );
}

/// What `items` and `rows` give the buckets of `as_of`'s month, gathered as the ledger does.
fn gathered(as_of: Date, items: Vec<ItemInput>, rows: &[SpentTransaction]) -> BucketsInput {
    let forecast = ForecastInput {
        today: TODAY,
        as_of,
        category_spent: spent_in(rows, as_of.first_of_month(), as_of),
        spent_transactions: posted_by(rows, as_of),
        items,
        ..household()
    };
    let asked = month(as_of);
    let first = long_budgets(&forecast.items, asked)
        .unwrap()
        .iter()
        .map(|long| month(long.period.from))
        .chain((asked < month(TODAY)).then_some(asked))
        .min();
    BucketsInput {
        month: asked,
        months: first.map(|first| recorded(first, asked, &forecast, rows)),
        free_money: (as_of == TODAY).then(|| compute_free_money(&forecast).unwrap()),
        forecast,
        closed_since: BTreeSet::new(),
    }
}

fn on(as_of: Date, items: Vec<ItemInput>, rows: &[SpentTransaction]) -> Buckets {
    compute_buckets(&gathered(as_of, items, rows)).unwrap()
}

fn this_month(items: Vec<ItemInput>, rows: &[SpentTransaction]) -> Buckets {
    on(TODAY, items, rows)
}

fn named<'a>(answer: &'a Buckets, name: &str) -> &'a Bucket {
    answer
        .buckets
        .iter()
        .find(|bucket| bucket.name == name)
        .unwrap()
}

/// Planned, spent, left and over.
fn figures(answer: &Buckets, name: &str) -> [i64; 4] {
    let bucket = named(answer, name);
    [bucket.planned, bucket.spent, bucket.left, bucket.over].map(|money| money.minor_units)
}

/// A rent whose first month is November, so no older one takes its payment.
fn rent(category: CategoryId) -> ItemInput {
    rent_from(date(2026, 11, 5), category)
}

fn rent_from(anchor_on: Date, category: CategoryId) -> ItemInput {
    monthly("Rent", usd(1_000), anchor_on, category)
}

fn food_budget(minor: i64, category: CategoryId) -> ItemInput {
    budget(monthly("Groceries", usd(minor), date(2026, 1, 1), category))
}

fn quarterly(anchor_on: Date, category: CategoryId) -> ItemInput {
    budget(ItemInput {
        schedule: every(3, IntervalUnit::Months, anchor_on),
        ..monthly("Clothes", usd(300), anchor_on, category)
    })
}

#[test]
fn a_bills_spent_is_its_payment() {
    let home = CategoryId::new();
    let answer = this_month(
        vec![rent(home)],
        &[paid_on(home, usd(1_080), date(2026, 11, 5))],
    );
    assert_eq!(figures(&answer, "Rent"), [1_000, 1_080, 0, 80]);
    let bucket = named(&answer, "Rent");
    assert_eq!(bucket.kind, BucketKind::Bill);
    assert_eq!(bucket.tier, PlanTier::MustPay);
    assert_eq!((bucket.period, bucket.pace), (None, None));
}

#[test]
fn a_bill_paid_less_is_a_saving() {
    let home = CategoryId::new();
    let answer = this_month(
        vec![rent(home)],
        &[paid_on(home, usd(950), date(2026, 11, 5))],
    );
    assert_eq!(figures(&answer, "Rent"), [1_000, 950, 0, 0]);
}

/// Due on the 5th and unpaid, or due on the 25th: both still need their amount.
#[test]
fn an_unpaid_bill_is_left() {
    let home = CategoryId::new();
    let answer = this_month(
        vec![
            rent(home),
            one_off("Roof", usd(70), date(2026, 11, 25), CategoryId::new()),
        ],
        &[],
    );
    assert_eq!(figures(&answer, "Rent"), [1_000, 0, 1_000, 0]);
    assert_eq!(figures(&answer, "Roof"), [70, 0, 70, 0]);
    assert_eq!(named(&answer, "Roof").kind, BucketKind::OneOff);
}

/// A weekly bill of 100 on the 2nd, 9th, 16th, 23rd and 30th: 108 and 95 paid the first two. The
/// saving on one doesn't hide the excess on the other, nor the three still to pay.
#[test]
fn a_bills_occurrences_are_counted_apart() {
    let home = CategoryId::new();
    let mut cleaner = monthly("Cleaner", usd(100), date(2026, 11, 2), home);
    cleaner.schedule = every(1, IntervalUnit::Weeks, date(2026, 11, 2));
    let answer = this_month(
        vec![cleaner],
        &[
            paid_on(home, usd(108), date(2026, 11, 2)),
            paid_on(home, usd(95), date(2026, 11, 9)),
        ],
    );
    assert_eq!(figures(&answer, "Cleaner"), [500, 203, 300, 8]);
}

#[test]
fn a_skipped_bill_needs_nothing() {
    let home = CategoryId::new();
    let mut skipped = rent(home);
    skipped
        .settled
        .insert(month(TODAY), SettlementKind::Skipped);
    let answer = this_month(vec![skipped], &[]);
    assert_eq!(figures(&answer, "Rent"), [1_000, 0, 0, 0]);
}

/// A person said it was paid, some way no transaction shows.
#[test]
fn a_bill_settled_as_paid_spent_its_amount() {
    let home = CategoryId::new();
    let mut settled = rent(home);
    settled.settled.insert(month(TODAY), SettlementKind::Paid);
    let answer = this_month(vec![settled], &[]);
    assert_eq!(figures(&answer, "Rent"), [1_000, 1_000, 0, 0]);
}

/// October's rent of the 28th was paid on 3 November: it is October's, and November's is unpaid.
#[test]
fn a_bill_paid_early_next_month_is_paid_in_its_month() {
    let home = CategoryId::new();
    let items = vec![monthly("Rent", usd(1_000), date(2026, 10, 28), home)];
    let rows = [paid_on(home, usd(1_000), date(2026, 11, 3))];
    let october = on(LAST_OF_OCTOBER, items.clone(), &rows);
    assert_eq!(figures(&october, "Rent"), [1_000, 1_000, 0, 0]);
    let november = this_month(items, &rows);
    assert_eq!(figures(&november, "Rent"), [1_000, 0, 1_000, 0]);
}

/// Two versions of one budget, raised and made essential from November: each month has one
/// bucket, with its own month's values.
#[test]
fn a_month_reads_the_version_in_force() {
    let food = CategoryId::new();
    let first = ItemInput {
        in_force: MonthSpan {
            from: None,
            until: Some(month(TODAY)),
        },
        ..food_budget(300, food)
    };
    let raised = ItemInput {
        amount: usd(350),
        tier: Some(PlanTier::Essentials),
        in_force: MonthSpan {
            from: Some(month(TODAY)),
            until: None,
        },
        ..first.clone()
    };
    for (as_of, planned, tier, effective_from) in [
        (LAST_OF_OCTOBER, 300, PlanTier::Flexible, None),
        (TODAY, 350, PlanTier::Essentials, Some(month(TODAY))),
    ] {
        let answer = on(as_of, vec![first.clone(), raised.clone()], &[]);
        let [bucket] = answer.buckets.as_slice() else {
            panic!("expected one bucket");
        };
        assert_eq!(bucket.planned, usd(planned));
        assert_eq!(bucket.tier, tier);
        assert_eq!(bucket.effective_from, effective_from);
    }
}
