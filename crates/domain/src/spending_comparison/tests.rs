use proptest::prelude::*;
use uuid::Uuid;

use super::*;
use crate::fx::RateBook;
use crate::ids::CategoryGroupId;
use crate::spending::{SpendingBy, SpendingUncategorized};

fn day(text: &str) -> Date {
    text.parse().unwrap()
}

fn currency(code: &str) -> Currency {
    Currency::parse(code).unwrap()
}

fn category(n: u32) -> CategoryId {
    CategoryId::from_uuid(Uuid::from_u128(u128::from(n)))
}

fn transaction(n: u32) -> TransactionId {
    TransactionId::from_uuid(Uuid::from_u128(u128::from(n)))
}

/// Transaction `n`, one split of `net_minor` dollars in expense category `of`.
fn split(n: u32, of: u32, net_minor: i64) -> SpendingSplit {
    SpendingSplit {
        transaction: transaction(n),
        posted_on: day("2026-10-05"),
        currency: currency("USD"),
        category: category(of),
        category_name: format!("Category {of}"),
        kind: CategoryKind::Expense,
        group: CategoryGroupId::from_uuid(Uuid::from_u128(1)),
        group_name: "Group".to_owned(),
        payee: None,
        description: "CARD 1234".to_owned(),
        assignee: None,
        for_goal: false,
        net_minor,
        left_out_minor: 0,
        possible_duplicate_minor: 0,
        possible_duplicate_lowering_minor: 0,
    }
}

fn read_of(splits: Vec<SpendingSplit>) -> SpendingInput {
    SpendingInput {
        from: day("2026-10-01"),
        to: day("2026-10-31"),
        today: day("2026-10-31"),
        by: SpendingBy::Category,
        monthly: false,
        limit: usize::MAX,
        splits,
        not_household: Vec::new(),
        uncategorized: Vec::new(),
        moved: Vec::new(),
        cross_currency_links: Vec::new(),
        rates: RateBook::default(),
    }
}

/// October compared with what `reads` say, the current period first.
fn comparing(reads: Vec<Option<SpendingInput>>, set_apart: &[u32]) -> ComparisonInput {
    ComparisonInput {
        span: ComparisonSpan::Month,
        history_from: None,
        reads: reads
            .into_iter()
            .map(|input| PeriodRead {
                period: ComparedPeriod {
                    from: day("2026-10-01"),
                    to: day("2026-10-31"),
                    covers: PeriodCovers::SameDates,
                    history_too_short: input.is_none(),
                },
                input,
            })
            .collect(),
        set_apart: set_apart.iter().copied().map(category).collect(),
        purchases: false,
    }
}

/// Each period as its days, `!` marking one the history is too short for.
fn periods(span: ComparisonSpan, today: &str, history_from: Option<&str>) -> Vec<String> {
    compared_periods(span, day(today), history_from.map(day))
        .unwrap()
        .iter()
        .map(|period| {
            let short = if period.history_too_short { "!" } else { "" };
            format!("{}..{}{short}", period.from, period.to)
        })
        .collect()
}

#[test]
fn a_span_is_compared_with_the_same_dates_a_year_earlier() {
    use ComparisonSpan::{Month, Quarter, Year};
    for (span, today, expected) in [
        (
            Month,
            "2026-10-15",
            ["2026-10-01..2026-10-15", "2025-10-01..2025-10-15"],
        ),
        (
            Quarter,
            "2026-12-31",
            ["2026-10-01..2026-12-31", "2025-10-01..2025-12-31"],
        ),
        (
            Quarter,
            "2027-01-01",
            ["2027-01-01..2027-01-01", "2026-01-01..2026-01-01"],
        ),
        (
            Quarter,
            "2026-06-30",
            ["2026-04-01..2026-06-30", "2025-04-01..2025-06-30"],
        ),
        (
            Year,
            "2026-12-31",
            ["2026-01-01..2026-12-31", "2025-01-01..2025-12-31"],
        ),
        (
            Year,
            "2027-01-01",
            ["2027-01-01..2027-01-01", "2026-01-01..2026-01-01"],
        ),
        // A 29 February compares with the 28th, and a 28th with a 28th.
        (
            Month,
            "2028-02-29",
            ["2028-02-01..2028-02-29", "2027-02-01..2027-02-28"],
        ),
        (
            Month,
            "2029-02-28",
            ["2029-02-01..2029-02-28", "2028-02-01..2028-02-28"],
        ),
    ] {
        assert_eq!(periods(span, today, Some("2020-01-01")), expected);
    }
}

#[test]
fn years_go_back_ten_each_to_the_same_day_and_whole() {
    let found = periods(ComparisonSpan::Years, "2028-02-29", Some("2000-01-01"));

    assert_eq!(found.len(), 19);
    assert_eq!(
        found[..3],
        [
            "2028-01-01..2028-02-29",
            "2027-01-01..2027-02-28",
            "2027-01-01..2027-12-31",
        ]
    );
    assert_eq!(found[7], "2024-01-01..2024-02-29", "a leap day again");
    assert_eq!(found[18], "2019-01-01..2019-12-31");
}

#[test]
fn a_history_that_begins_after_an_earlier_period_is_too_short() {
    use ComparisonSpan::{Month, Years};
    for (span, history_from, expected) in [
        (Month, Some("2025-10-01"), vec!["2025-10-01..2025-10-15"]),
        (Month, Some("2025-10-02"), vec!["2025-10-01..2025-10-15!"]),
        (Month, None, vec!["2025-10-01..2025-10-15!"]),
        (
            Years,
            Some("2024-03-02"),
            vec![
                "2025-01-01..2025-10-15",
                "2025-01-01..2025-12-31",
                "2024-01-01..2024-10-15!",
            ],
        ),
    ] {
        assert_eq!(periods(span, "2026-10-15", history_from)[1..], expected);
    }
}

#[test]
fn every_line_has_an_amount_in_each_period_read_and_none_in_the_others() {
    let current = read_of(vec![split(1, 1, -500), split(2, 2, -900), split(3, 3, -70)]);
    let earlier = read_of(vec![split(4, 1, -400), split(5, 4, -100)]);

    let found = compare(comparing(vec![Some(current), Some(earlier), None], &[2])).unwrap();

    let [dollars] = found.currencies.as_slice() else {
        panic!("expected one currency");
    };
    let amounts = |lines: &[ComparedLine]| -> Vec<(String, Vec<Option<i64>>)> {
        lines
            .iter()
            .map(|line| {
                let amounts = line.amounts.iter();
                (
                    line.name.clone(),
                    amounts.map(|money| money.map(|m| m.minor_units)).collect(),
                )
            })
            .collect()
    };
    assert_eq!(
        amounts(&dollars.everyday_lines),
        [
            ("Category 1".to_owned(), vec![Some(500), Some(400), None]),
            ("Category 3".to_owned(), vec![Some(70), Some(0), None]),
            ("Category 4".to_owned(), vec![Some(0), Some(100), None]),
        ]
    );
    assert_eq!(
        amounts(&dollars.set_apart_lines),
        [("Category 2".to_owned(), vec![Some(900), Some(0), None])]
    );
    assert!(dollars.figures[2].is_none());
}

#[test]
fn a_transaction_split_over_both_parts_is_one_in_the_total() {
    let read = read_of(vec![split(1, 1, -500), split(1, 2, -900)]);

    let found = compare(comparing(vec![Some(read)], &[2])).unwrap();

    let figures = found.currencies[0].figures[0].as_ref().unwrap();
    assert_eq!(
        (
            figures.total.count,
            figures.everyday.count,
            figures.set_apart.count
        ),
        (1, 1, 1)
    );
}

#[test]
fn currencies_stay_apart_and_what_has_no_category_has_its_own_figure() {
    let euros = SpendingSplit {
        currency: currency("EUR"),
        ..split(2, 1, -300)
    };
    let current = read_of(vec![split(1, 1, -500), euros]);
    let mut earlier = read_of(Vec::new());
    earlier.uncategorized = vec![SpendingUncategorized {
        currency: currency("CAD"),
        out_count: 2,
        out_minor: 800,
        in_count: 0,
        in_minor: 0,
    }];

    let found = compare(comparing(vec![Some(current), Some(earlier)], &[])).unwrap();

    let summary: Vec<(String, Vec<(i64, i64)>)> = found
        .currencies
        .iter()
        .map(|one| {
            let figures = one.figures.iter().flatten();
            (
                one.currency.to_string(),
                figures
                    .map(|one| {
                        (
                            one.total.amount.minor_units,
                            one.uncategorized.total.minor_units,
                        )
                    })
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("CAD".to_owned(), vec![(0, 0), (0, 800)]),
            ("EUR".to_owned(), vec![(300, 0), (0, 0)]),
            ("USD".to_owned(), vec![(500, 0), (0, 0)]),
        ]
    );
}

#[test]
fn the_largest_purchases_are_what_each_transaction_spent() {
    let mut splits: Vec<SpendingSplit> =
        (1..=12).map(|n| split(n, 1, -100 * i64::from(n))).collect();
    // Two splits of one transaction, one of them taken back, and a refund by itself.
    splits.push(split(20, 1, -5_000));
    splits.push(split(20, 1, 1_000));
    splits.push(split(21, 1, 9_000));
    // As much as transaction 12, and later.
    splits.push(SpendingSplit {
        posted_on: day("2026-10-06"),
        possible_duplicate_minor: 1_200,
        ..split(22, 1, -1_200)
    });
    let mut input = comparing(vec![Some(read_of(splits))], &[]);
    input.purchases = true;

    let found = compare(input).unwrap();

    let figures = found.currencies[0].figures[0].as_ref().unwrap();
    let listed: Vec<(TransactionId, i64, bool)> = figures
        .largest_purchases
        .as_ref()
        .unwrap()
        .iter()
        .map(|one| {
            (
                one.transaction,
                one.amount.minor_units,
                one.possible_duplicate,
            )
        })
        .collect();
    let expected: Vec<(TransactionId, i64, bool)> = [(20, 4_000, false), (22, 1_200, true)]
        .into_iter()
        .chain((5..=12).rev().map(|n| (n, 100 * i64::from(n), false)))
        .map(|(n, amount, duplicate)| (transaction(n), amount, duplicate))
        .collect();
    assert_eq!(listed, expected);
}

#[test]
fn a_total_too_large_to_represent_is_refused() {
    let read = read_of(vec![split(1, 1, -i64::MAX), split(2, 2, -i64::MAX)]);

    assert_eq!(
        compare(comparing(vec![Some(read)], &[2])),
        Err(ForecastError::OutOfRange)
    );
}

proptest! {
    /// Whatever is spent and set apart, each period's total is the spending report's, the two
    /// parts add up to it, and so do the lines.
    #[test]
    fn everyday_and_set_apart_are_the_whole(
        spent in prop::collection::vec((1_u32..30, 0_u32..6, -10_000_i64..10_000), 0..40),
        apart in prop::collection::vec(0_u32..6, 0..4),
    ) {
        let read = read_of(
            spent
                .into_iter()
                .map(|(n, of, amount)| split(n, of, amount))
                .collect(),
        );
        let report = spending(&read).unwrap();

        let found = compare(comparing(vec![Some(read)], &apart)).unwrap();

        prop_assert_eq!(found.currencies.len(), report.currencies.len());
        for (compared, reported) in found.currencies.iter().zip(&report.currencies) {
            let figures = compared.figures[0].as_ref().unwrap();
            prop_assert_eq!(figures.total, ComparedSums::from(&reported.spending.total));
            prop_assert_eq!(
                figures.everyday.amount.minor_units + figures.set_apart.amount.minor_units,
                figures.total.amount.minor_units
            );
            for (part, lines) in [
                (figures.everyday, &compared.everyday_lines),
                (figures.set_apart, &compared.set_apart_lines),
            ] {
                let lines: i64 = lines
                    .iter()
                    .map(|line| line.amounts[0].unwrap().minor_units)
                    .sum();
                prop_assert_eq!(lines, part.amount.minor_units);
            }
        }
    }
}
