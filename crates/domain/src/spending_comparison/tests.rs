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
        person: crate::spending::SpendingPerson::Nobody,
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
fn comparing(
    reads: Vec<Option<SpendingInput>>,
    set_apart: &[u32],
) -> Result<SpendingComparison, ForecastError> {
    comparing_purchases(reads, set_apart, false)
}

fn comparing_purchases(
    reads: Vec<Option<SpendingInput>>,
    set_apart: &[u32],
    purchases: bool,
) -> Result<SpendingComparison, ForecastError> {
    let set_apart = set_apart.iter().copied().map(category).collect();
    let mut periods = Vec::new();
    for input in reads {
        let period = ComparedPeriod {
            from: day("2026-10-01"),
            to: day("2026-10-31"),
            covers: PeriodCovers::SameDates,
            history_too_short: input.is_none(),
        };
        let summary = input
            .map(|input| summarize(input, &set_apart, purchases))
            .transpose()?;
        periods.push((period, summary));
    }
    compare(ComparisonInput {
        span: ComparisonSpan::Month,
        accounts: Vec::new(),
        periods,
    })
}

/// Which dates each period covers, in order.
fn covers(span: ComparisonSpan, today: &str) -> Vec<PeriodCovers> {
    compared_periods(span, day(today), Some(day("2000-01-01")))
        .unwrap()
        .iter()
        .map(|period| period.covers)
        .collect()
}

/// On 31 December the dates of the two are the same, and what they cover still isn't.
#[test]
fn a_past_year_to_the_same_day_and_whole_are_told_apart() {
    use PeriodCovers::{SameDates, SoFar, Whole};
    for today in ["2026-12-31", "2027-01-01", "2028-02-29"] {
        let mut expected = vec![SoFar];
        for _ in 0..9 {
            expected.extend([SameDates, Whole]);
        }
        assert_eq!(covers(ComparisonSpan::Years, today), expected, "{today}");
        for span in [
            ComparisonSpan::Month,
            ComparisonSpan::Quarter,
            ComparisonSpan::Year,
        ] {
            assert_eq!(covers(span, today), [SoFar, SameDates], "{span:?} {today}");
        }
    }
    assert_eq!(
        periods(ComparisonSpan::Years, "2026-12-31", Some("2000-01-01"))[..3],
        [
            "2026-01-01..2026-12-31",
            "2025-01-01..2025-12-31",
            "2025-01-01..2025-12-31",
        ]
    );
}

/// Only an account that may have spent, and only when an earlier period with figures begins
/// before it does.
#[test]
fn an_account_is_named_when_an_earlier_period_begins_before_its_history() {
    let account = |n: u32| AccountId::from_uuid(Uuid::from_u128(u128::from(n)));
    let history = |n: u32, first_on: &str, spends: bool| AccountHistory {
        account: account(n),
        first_on: day(first_on),
        spends,
    };
    for (span, accounts, expected, what) in [
        (
            ComparisonSpan::Year,
            vec![
                history(1, "2025-01-01", true),
                history(4, "2026-10-15", true),
                history(3, "2025-01-02", true),
                history(2, "2026-10-15", true),
                history(5, "2026-03-01", false),
            ],
            vec![(3, "2025-01-02"), (2, "2026-10-15"), (4, "2026-10-15")],
            "one that begins with the period is known in full",
        ),
        (
            ComparisonSpan::Month,
            vec![
                history(1, "2020-01-01", true),
                history(2, "2025-10-01", true),
            ],
            vec![],
            "a start before this month's dates a year ago changes nothing",
        ),
        (
            ComparisonSpan::Year,
            vec![
                history(1, "2025-02-01", true),
                history(2, "2026-03-01", true),
            ],
            vec![],
            "the earlier period has no figure to mislead",
        ),
        (
            ComparisonSpan::Years,
            vec![
                history(1, "2023-06-01", true),
                history(2, "2023-12-01", true),
                history(3, "2024-01-02", true),
            ],
            vec![(3, "2024-01-02")],
            "2023 has no figures, 2024 has",
        ),
    ] {
        let periods = compared_periods(span, day("2026-10-15"), history_from(&accounts))
            .unwrap()
            .into_iter()
            .map(|period| {
                let summary = (!period.history_too_short)
                    .then(|| summarize(read_of(Vec::new()), &BTreeSet::new(), false).unwrap());
                (period, summary)
            })
            .collect();

        let found = compare(ComparisonInput {
            span,
            accounts,
            periods,
        })
        .unwrap();

        let expected: Vec<ComparisonCaution> = expected
            .into_iter()
            .map(
                |(n, first_on)| ComparisonCaution::AccountHistoryStartsLater {
                    account: account(n),
                    first_on: day(first_on),
                },
            )
            .collect();
        assert_eq!(found.cautions, expected, "{what}");
    }
}

/// Every figure of each part, in amounts no two of which are alike.
#[test]
fn goals_duplicates_and_what_is_left_out_stay_in_their_part() {
    let of_goal = |split: SpendingSplit| SpendingSplit {
        for_goal: true,
        ..split
    };
    let left_out = |n, of, minor| SpendingSplit {
        left_out_minor: minor,
        ..split(n, of, 0)
    };
    let copy = |n, of, minor| SpendingSplit {
        possible_duplicate_minor: minor,
        ..split(n, of, -minor)
    };
    let copied_refund = |n, of, minor| SpendingSplit {
        possible_duplicate_lowering_minor: minor,
        ..split(n, of, minor)
    };
    let read = read_of(vec![
        split(1, 1, -500),
        of_goal(split(2, 1, -900)),
        left_out(3, 1, 210),
        copy(4, 1, 220),
        copied_refund(5, 1, 40),
        split(1, 2, -4_000),
        of_goal(split(6, 2, -7_000)),
        left_out(7, 2, 3_000),
        copy(8, 2, 600),
        copied_refund(9, 2, 80),
    ]);

    let found = comparing(vec![Some(read)], &[2]).unwrap();

    let figures = found.currencies[0].figures[0].as_ref().unwrap();
    let dollars = |minor_units| Money {
        minor_units,
        currency: currency("USD"),
    };
    for (part, sums, [amount, for_goals, left_out, copies, lowering], count) in [
        ("total", figures.total, [13_100, 7_900, 3_210, 820, 120], 7),
        ("everyday", figures.everyday, [1_580, 900, 210, 220, 40], 4),
        (
            "set_apart",
            figures.set_apart,
            [11_520, 7_000, 3_000, 600, 80],
            4,
        ),
    ] {
        let expected = ComparedSums {
            amount: dollars(amount),
            count,
            for_goals: dollars(for_goals),
            left_out: dollars(left_out),
            possible_duplicate: dollars(copies),
            possible_duplicate_lowering: dollars(lowering),
        };
        assert_eq!(sums, expected, "{part}");
    }
}

/// Eleven in each currency, the last two alike in amount and day.
#[test]
fn each_currency_has_its_own_ten_purchases_and_a_tie_goes_to_the_first_id() {
    let mut splits = Vec::new();
    for (code, first, unit) in [("USD", 100, 1_000), ("EUR", 200, 10)] {
        let amounts = (1..=9).map(|n| (first + n, unit * i64::from(n)));
        for (n, amount) in amounts.chain([(first + 31, 5), (first + 30, 5)]) {
            splits.push(SpendingSplit {
                currency: currency(code),
                ..split(n, 1, -amount)
            });
        }
    }

    let found = comparing_purchases(vec![Some(read_of(splits))], &[], true).unwrap();

    let listed: Vec<(String, Vec<TransactionId>)> = found
        .currencies
        .iter()
        .map(|one| {
            let purchases = one.figures[0].as_ref().unwrap().largest_purchases.as_ref();
            let ids = purchases.unwrap().iter().map(|one| one.transaction);
            (one.currency.to_string(), ids.collect())
        })
        .collect();
    let ids = |numbers: [u32; 10]| numbers.map(transaction).to_vec();
    assert_eq!(
        listed,
        [
            (
                "EUR".to_owned(),
                ids([209, 208, 207, 206, 205, 204, 203, 202, 201, 230])
            ),
            (
                "USD".to_owned(),
                ids([109, 108, 107, 106, 105, 104, 103, 102, 101, 130])
            ),
        ]
    );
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

    let found = (comparing(vec![Some(current), Some(earlier), None], &[2])).unwrap();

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

    let found = (comparing(vec![Some(read)], &[2])).unwrap();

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

    let found = (comparing(vec![Some(current), Some(earlier)], &[])).unwrap();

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

    let found = comparing_purchases(vec![Some(read_of(splits))], &[], true).unwrap();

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
        (comparing(vec![Some(read)], &[2])),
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

        let found = (comparing(vec![Some(read)], &apart)).unwrap();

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
