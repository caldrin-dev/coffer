use std::collections::BTreeSet;

use jiff::civil::Date;
use proptest::prelude::*;
use uuid::Uuid;

use super::*;

fn day(text: &str) -> Date {
    text.parse().unwrap()
}

fn usd() -> Currency {
    Currency::parse("USD").unwrap()
}

fn eur() -> Currency {
    Currency::parse("EUR").unwrap()
}

fn id(n: u32) -> Uuid {
    Uuid::from_u128(u128::from(n))
}

fn category(n: u32) -> CategoryId {
    CategoryId::from_uuid(id(n))
}

/// Transaction `n`, one split of `net_minor` in expense category `of`, in group `of / 2`.
fn split(n: u32, of: u32, net_minor: i64) -> SpendingSplit {
    SpendingSplit {
        transaction: TransactionId::from_uuid(id(n)),
        posted_on: day("2026-10-05"),
        currency: usd(),
        category: category(of),
        category_name: format!("Category {of}"),
        kind: CategoryKind::Expense,
        group: CategoryGroupId::from_uuid(id(of / 2)),
        group_name: format!("Group {}", of / 2),
        payee: Some(format!("Shop {of}")),
        description: "CARD 1234".to_owned(),
        person: SpendingPerson::Nobody,
        for_goal: false,
        net_minor,
        left_out_minor: 0,
        possible_duplicate_minor: 0,
        possible_duplicate_lowering_minor: 0,
    }
}

fn input(splits: Vec<SpendingSplit>) -> SpendingInput {
    SpendingInput {
        from: day("2026-10-01"),
        to: day("2026-10-31"),
        today: day("2026-11-15"),
        by: SpendingBy::Category,
        monthly: false,
        limit: 50,
        splits,
        not_household: Vec::new(),
        uncategorized: Vec::new(),
        moved: Vec::new(),
        cross_currency_links: Vec::new(),
        rates: RateBook::default(),
    }
}

fn only(input: &SpendingInput) -> CurrencySpending {
    let mut report = spending(input).unwrap();
    assert_eq!(report.currencies.len(), 1);
    report.currencies.remove(0)
}

fn names_and_amounts(list: &SpendingList) -> Vec<(Option<&str>, i64)> {
    list.lines
        .iter()
        .map(|line| (line.name.as_deref(), line.amount.minor_units))
        .collect()
}

#[test]
fn lines_are_largest_first_then_by_name_and_a_refund_line_stays_last() {
    let found = only(&input(vec![
        split(1, 3, -500),
        split(2, 1, -500),
        split(3, 2, -900),
        split(4, 4, 250),
    ]));

    assert_eq!(
        names_and_amounts(&found.spending),
        [
            (Some("Category 2"), 900),
            (Some("Category 1"), 500),
            (Some("Category 3"), 500),
            (Some("Category 4"), -250),
        ]
    );
    assert_eq!(found.spending.total.amount.minor_units, 1_650);
    assert_eq!(found.spending.total.count, 4);
}

#[test]
fn lines_past_the_limit_are_summed_in_other() {
    let mut asked = input(vec![
        split(1, 1, -500),
        split(2, 2, -300),
        split(3, 3, -200),
    ]);
    asked.limit = 1;

    let found = only(&asked);

    assert_eq!(
        names_and_amounts(&found.spending),
        [(Some("Category 1"), 500)]
    );
    assert_eq!(found.spending.other.lines, 2);
    assert_eq!(found.spending.other.amount.minor_units, 500);
    assert_eq!(found.spending.other.count, 2);
    assert_eq!(found.spending.total.amount.minor_units, 1_000);
}

#[test]
fn a_transaction_split_over_two_lines_is_one_in_total() {
    let found = only(&input(vec![split(1, 1, -500), split(1, 2, -300)]));

    assert_eq!(found.spending.lines[0].count, 1);
    assert_eq!(found.spending.lines[1].count, 1);
    assert_eq!(found.spending.total.count, 1);
}

#[test]
fn income_is_positive_beside_spending_and_transfers_are_neither() {
    let mut pay = split(1, 1, 3_000);
    pay.kind = CategoryKind::Income;
    let mut sweep = split(2, 2, -700);
    sweep.kind = CategoryKind::Transfer;

    let found = only(&input(vec![pay, sweep, split(3, 3, -100)]));

    assert_eq!(found.income.total.amount.minor_units, 3_000);
    assert_eq!(
        names_and_amounts(&found.spending),
        [(Some("Category 3"), 100)]
    );
}

#[test]
fn a_goal_split_counts_in_its_line_and_says_how_much() {
    let mut goal = split(1, 1, -400);
    goal.for_goal = true;

    let found = only(&input(vec![goal, split(2, 1, -100)]));

    let line = &found.spending.lines[0];
    assert_eq!(line.amount.minor_units, 500);
    assert_eq!(line.for_goals.minor_units, 400);
    assert_eq!(found.spending.total.for_goals.minor_units, 400);
}

#[test]
fn money_left_out_and_possible_duplicates_are_said_on_the_line() {
    let mut removed = split(1, 1, 0);
    removed.left_out_minor = 800;
    let mut twice = split(2, 2, -300);
    twice.possible_duplicate_minor = 300;

    let found = only(&input(vec![removed, twice]));

    let [kept, gone] = found.spending.lines.as_slice() else {
        panic!("two lines");
    };
    assert_eq!(kept.possible_duplicate.minor_units, 300);
    assert_eq!(gone.amount.minor_units, 0);
    assert_eq!(gone.count, 0, "nothing of it is in the amount");
    assert_eq!(gone.left_out.minor_units, 800);
}

#[test]
fn a_duplicate_that_lowers_a_total_is_said_apart_on_line_month_and_sums() {
    let mut refund = split(1, 1, 300);
    refund.possible_duplicate_lowering_minor = 300;
    let mut asked = input(vec![split(2, 1, -1_000), refund]);
    asked.monthly = true;

    let found = only(&asked);

    let line = &found.spending.lines[0];
    assert_eq!(line.amount.minor_units, 700);
    assert_eq!(line.possible_duplicate.minor_units, 0);
    assert_eq!(line.possible_duplicate_lowering.minor_units, 300);
    assert_eq!(
        found.spending.total.possible_duplicate_lowering.minor_units,
        300
    );
    let month = &line.months.as_ref().expect("months")[0];
    assert_eq!(month.possible_duplicate_lowering.minor_units, 300);
}

#[test]
fn another_persons_money_is_only_said_apart() {
    let mut asked = input(Vec::new());
    asked.not_household = vec![SpendingNotHousehold {
        currency: usd(),
        net_minor: -900,
    }];

    let found = only(&asked);

    assert_eq!(found.spending.lines.len(), 0);
    assert_eq!(found.not_the_households.net.minor_units, -900);
}

#[test]
fn a_group_line_sums_its_categories() {
    let mut asked = input(vec![split(1, 2, -500), split(2, 3, -300)]);
    asked.by = SpendingBy::Group;

    let found = only(&asked);

    assert_eq!(names_and_amounts(&found.spending), [(Some("Group 1"), 800)]);
    assert_eq!(
        found.spending.lines[0].key,
        Some(id(1).to_string()),
        "the group's id"
    );
}

#[test]
fn a_payee_ignores_case_and_space_and_takes_its_latest_spelling() {
    let mut old = split(1, 1, -500);
    old.payee = Some("corner SHOP".to_owned());
    old.posted_on = day("2026-10-02");
    let mut new = split(2, 2, -300);
    new.payee = Some(" Corner Shop ".to_owned());
    new.posted_on = day("2026-10-09");
    let mut bare = split(3, 1, -100);
    bare.payee = None;
    bare.description = "Corner Shop".to_owned();
    let mut asked = input(vec![new, old, bare]);
    asked.by = SpendingBy::Payee;

    let found = only(&asked);

    let [shop, described] = found.spending.lines.as_slice() else {
        panic!("a payee and a description stay apart");
    };
    assert_eq!(shop.key.as_deref(), Some("corner shop"));
    assert_eq!(shop.name.as_deref(), Some("Corner Shop"));
    assert_eq!(shop.from, Some(SpendingTextFrom::Payee));
    assert_eq!(shop.amount.minor_units, 800);
    assert_eq!(described.from, Some(SpendingTextFrom::Description));
    assert_eq!(described.amount.minor_units, 100);
}

#[test]
fn assignees_are_members_or_nobody() {
    let member = MemberId::from_uuid(id(9));
    let mut mine = split(1, 1, -500);
    mine.person = SpendingPerson::Member(member, "Alice".to_owned());
    // Two children with one name, each somebody's answer.
    let child = |n: u32, net_minor| SpendingSplit {
        person: SpendingPerson::NotAMember(
            BuyerLinkId::from_uuid(id(n)),
            crate::transactions::Buyer::parse("CLEO").unwrap().shown(),
        ),
        ..split(n, 1, net_minor)
    };
    let mut asked = input(vec![
        mine,
        split(2, 1, -300),
        child(3, -200),
        child(4, -100),
    ]);
    asked.by = SpendingBy::Assignee;
    assert!(
        !format!("{:?}", asked.splits).contains("CLEO"),
        "a bank's name never reaches a `Debug`, which a log could print"
    );

    let found = only(&asked);

    assert_eq!(
        names_and_amounts(&found.spending),
        [
            (Some("Alice"), 500),
            (None, 300),
            (Some("CLEO"), 200),
            (Some("CLEO"), 100),
        ]
    );
    let lines = &found.spending.lines;
    assert_eq!(lines[0].key, Some(id(9).to_string()));
    assert_eq!(lines[1].key, None);
    assert_eq!(lines[2].key, Some(id(3).to_string()));
    let not_members: Vec<bool> = lines.iter().map(|line| line.not_a_member).collect();
    assert_eq!(not_members, [false, false, true, true]);
}

#[test]
fn months_are_said_when_asked_for() {
    let mut september = split(1, 1, -200);
    september.posted_on = day("2026-09-20");
    let mut asked = input(vec![september, split(2, 1, -300)]);
    asked.from = day("2026-09-01");
    assert_eq!(only(&asked).spending.lines[0].months, None);
    asked.monthly = true;

    let found = only(&asked);

    let months: Vec<(String, i64, u32)> = found.spending.lines[0]
        .months
        .as_ref()
        .unwrap()
        .iter()
        .map(|month| {
            (
                month.month.first_day().to_string(),
                month.amount.minor_units,
                month.count,
            )
        })
        .collect();
    assert_eq!(
        months,
        [
            ("2026-09-01".to_owned(), 200, 1),
            ("2026-10-01".to_owned(), 300, 1),
        ]
    );
    assert_eq!(found.spending.total.months, found.spending.lines[0].months);
}

#[test]
fn partial_months_are_those_partly_covered_or_not_over() {
    let partial = |from: &str, to: &str, today: &str| -> Vec<String> {
        let mut asked = input(Vec::new());
        (asked.from, asked.to, asked.today) = (day(from), day(to), day(today));
        spending(&asked)
            .unwrap()
            .partial_months
            .iter()
            .map(|month| month.first_day().to_string())
            .collect()
    };

    assert_eq!(partial("2026-09-01", "2026-10-31", "2026-11-01").len(), 0);
    assert_eq!(
        partial("2026-09-02", "2026-10-30", "2026-11-15"),
        ["2026-09-01", "2026-10-01"]
    );
    assert_eq!(
        partial("2026-10-01", "2026-12-31", "2026-11-30"),
        ["2026-11-01", "2026-12-01"],
        "today's month isn't over, even on its last day"
    );
}

#[test]
fn each_currency_is_answered_on_its_own() {
    let mut euros = split(1, 1, -200);
    euros.currency = eur();
    let mut asked = input(vec![split(2, 1, -300), euros]);
    asked.uncategorized = vec![SpendingUncategorized {
        currency: eur(),
        out_count: 2,
        out_minor: 70,
        in_count: 1,
        in_minor: 5_000,
    }];
    asked.moved = vec![SpendingMoved {
        currency: usd(),
        out_minor: 40,
        in_minor: 30,
    }];

    let report = spending(&asked).unwrap();

    let [first, second] = report.currencies.as_slice() else {
        panic!("two currencies");
    };
    assert_eq!(first.currency, eur());
    assert_eq!(first.spending.total.amount.minor_units, 200);
    assert_eq!(first.uncategorized.count, 2);
    assert_eq!(first.uncategorized.total.minor_units, 70);
    assert_eq!(first.uncategorized_inflows.count, 1);
    assert_eq!(first.uncategorized_inflows.total.minor_units, 5_000);
    assert_eq!(
        first.income.total.amount.minor_units, 0,
        "nobody filed it as income"
    );
    assert_eq!(
        first.moved_between_counted_accounts.money_out.minor_units,
        0
    );
    assert_eq!(second.spending.total.amount.minor_units, 300);
    assert_eq!(
        second.moved_between_counted_accounts.money_in.minor_units,
        30
    );
}

#[test]
fn a_total_past_i64_is_refused() {
    let asked = input(vec![split(1, 1, -i64::MAX), split(2, 2, -i64::MAX)]);

    assert_eq!(spending(&asked), Err(ForecastError::OutOfRange));
}

proptest! {
    #[test]
    fn total_is_lines_plus_other_whatever_the_lines_stand_for(
        // No split is 0: the database refuses one.
        rows in prop::collection::vec(
            (0_u32..8, 0_u32..6, prop_oneof![-1_000_i64..0, 1_i64..1_000]),
            1..30,
        ),
        limit in 1_usize..5,
    ) {
        let splits: Vec<SpendingSplit> = rows
            .iter()
            .map(|&(transaction, of, net)| split(transaction, of, net))
            .collect();
        let mut totals = BTreeSet::new();
        for by in [
            SpendingBy::Category,
            SpendingBy::Group,
            SpendingBy::Payee,
            SpendingBy::Assignee,
        ] {
            let mut asked = input(splits.clone());
            (asked.by, asked.limit) = (by, limit);
            let found = only(&asked);
            let lines: i64 = found
                .spending
                .lines
                .iter()
                .map(|line| line.amount.minor_units)
                .sum();
            prop_assert!(found.spending.lines.len() <= limit);
            prop_assert_eq!(
                lines + found.spending.other.amount.minor_units,
                found.spending.total.amount.minor_units
            );
            totals.insert((
                found.spending.total.amount.minor_units,
                found.spending.total.count,
            ));
        }
        prop_assert_eq!(totals.len(), 1);
    }
}
