//! One row per row of the design's merging table (section 2), and that which side is kept
//! changes nothing else.

use std::collections::HashSet;

use proptest::prelude::*;

use super::SetBy::{Person, Token};
use super::*;
use crate::orders::tests::order;

/// A purchase's list in a case: who set it and its numbers.
type Side = Option<(SetBy, &'static [u32])>;

/// A list of made-up orders, each row holding the side it was on. A person's without a number
/// is an emptied one: a row without an order.
fn list(set_by: SetBy, side: char, numbers: &[u32]) -> OrderList<char> {
    let mut entries: Vec<Entry<char>> = numbers
        .iter()
        .map(|number| Entry {
            order: Some(order(&format!("shop.example:{number:04}"))),
            row: side,
        })
        .collect();
    if set_by == Person && entries.is_empty() {
        entries.push(Entry {
            order: None,
            row: side,
        });
    }
    OrderList { set_by, entries }
}

/// Each row as its side and number, `k7` for order 7 of the one kept and `k-` for its emptied
/// list.
fn rows(entries: &[Entry<char>]) -> String {
    let mut rows: Vec<String> = entries
        .iter()
        .map(|entry| {
            let text = entry
                .order
                .as_ref()
                .map_or_else(|| "-".to_owned(), Order::stored_text);
            let number = text.rsplit(':').next().unwrap_or_default();
            format!("{}{}", entry.row, number.trim_start_matches('0'))
        })
        .collect();
    rows.sort();
    rows.join(" ")
}

/// What the one kept holds, and the rows that went.
fn outcome(
    kept: Option<OrderList<char>>,
    duplicate: Option<OrderList<char>>,
    merger: SetBy,
    discard: bool,
) -> Result<(String, String), MergeError> {
    merge(kept, duplicate, merger, discard).map(|merged| {
        let list = merged.list.map_or_else(
            || "no list".to_owned(),
            |list| format!("{:?}: {}", list.set_by, rows(&list.entries)),
        );
        (list, rows(&merged.went))
    })
}

fn check(
    case: &str,
    (kept, duplicate): (Side, Side),
    (merger, discard): (SetBy, bool),
    expected: Result<(&str, &str), MergeError>,
) {
    let side = |side: Side, mark| side.map(|(by, numbers)| list(by, mark, numbers));
    let got = outcome(side(kept, 'k'), side(duplicate, 'd'), merger, discard);
    let expected = expected.map(|(list, went)| (list.to_owned(), went.to_owned()));
    assert_eq!(got, expected, "{case}");
}

#[test]
fn only_one_side_with_a_list_gives_that_list() {
    let token = (Token, false);
    check("neither", (None, None), token, Ok(("no list", "")));
    check(
        "the kept one's",
        (Some((Token, &[1])), None),
        token,
        Ok(("Token: k1", "")),
    );
    check(
        "the duplicate's",
        (None, Some((Person, &[1]))),
        token,
        Ok(("Person: d1", "")),
    );
    check(
        "an emptied one",
        (None, Some((Person, &[]))),
        token,
        Ok(("Person: d-", "")),
    );
    check(
        "a token's empty list is none",
        (Some((Token, &[])), None),
        token,
        Ok(("no list", "")),
    );
}

#[test]
fn a_persons_list_wins_over_a_tokens() {
    check(
        "the duplicate's",
        (Some((Token, &[1, 2])), Some((Person, &[2, 3]))),
        (Token, false),
        Ok(("Person: d2 d3 k2", "k1")),
    );
    check(
        "an emptied one",
        (Some((Person, &[])), Some((Token, &[1]))),
        (Token, false),
        Ok(("Person: k-", "d1")),
    );
}

#[test]
fn a_discarded_decision_is_named_among_what_went() {
    check(
        "the emptied one is discarded",
        (Some((Person, &[1])), Some((Person, &[]))),
        (Person, true),
        Ok(("Person: k1", "d-")),
    );
    check(
        "the emptied one is kept",
        (Some((Person, &[])), Some((Person, &[1]))),
        (Person, true),
        Ok(("Person: k-", "d1")),
    );
}

#[test]
fn two_tokens_lists_are_both_kept_up_to_ten() {
    check(
        "both",
        (Some((Token, &[1, 2])), Some((Token, &[2, 3]))),
        (Token, false),
        Ok(("Token: d2 d3 k1 k2", "")),
    );
    check(
        "ten together",
        (
            Some((Token, &[1, 2, 3, 4, 5, 6])),
            Some((Token, &[5, 6, 7, 8, 9, 10])),
        ),
        (Token, false),
        Ok(("Token: d10 d5 d6 d7 d8 d9 k1 k2 k3 k4 k5 k6", "")),
    );
    check(
        "eleven together",
        (
            Some((Token, &[1, 2, 3, 4, 5, 6])),
            Some((Token, &[7, 8, 9, 10, 11])),
        ),
        (Person, true),
        Err(MergeError::TooMany),
    );
}

#[test]
fn two_peoples_lists_must_agree_unless_a_person_discards_one() {
    check(
        "the same keep a row for each",
        (Some((Person, &[1, 2])), Some((Person, &[2, 1]))),
        (Token, false),
        Ok(("Person: d1 d2 k1 k2", "")),
    );
    check(
        "two emptied keep a row for each",
        (Some((Person, &[])), Some((Person, &[]))),
        (Token, false),
        Ok(("Person: d- k-", "")),
    );
    let differ = Err(MergeError::PeopleDiffer);
    check(
        "different",
        (Some((Person, &[1])), Some((Person, &[2]))),
        (Person, false),
        differ,
    );
    check(
        "one emptied",
        (Some((Person, &[1])), Some((Person, &[]))),
        (Person, false),
        differ,
    );
    check(
        "a token can't discard",
        (Some((Person, &[1])), Some((Person, &[2]))),
        (Token, true),
        differ,
    );
    check(
        "a person discards the duplicate's",
        (Some((Person, &[1, 2])), Some((Person, &[2, 3]))),
        (Person, true),
        Ok(("Person: d2 k1 k2", "d3")),
    );
}

fn who() -> impl Strategy<Value = SetBy> {
    prop_oneof![Just(Person), Just(Token)]
}

fn side() -> impl Strategy<Value = Option<(SetBy, Vec<u32>)>> {
    proptest::option::of((who(), proptest::collection::vec(1_u32..14, 0..8)))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn merging_is_the_same_whichever_side_is_kept(a in side(), b in side(), merger in who()) {
        let make = |side: &Option<(SetBy, Vec<u32>)>, mark| {
            side.as_ref().map(|(by, numbers)| list(*by, mark, numbers))
        };
        let one = outcome(make(&a, 'a'), make(&b, 'b'), merger, false);
        let other = outcome(make(&b, 'b'), make(&a, 'a'), merger, false);
        prop_assert_eq!(&one, &other);
        if let Ok((held, went)) = one {
            let held: HashSet<&str> = held.split(' ').skip(1).map(|row| &row[row.len().min(1)..]).collect();
            prop_assert!(went.split_whitespace().all(|row| !held.contains(&row[1..])));
        }
    }

    #[test]
    fn no_persons_row_is_lost_unless_discarded(a in side(), b in side(), merger in who()) {
        let make = |side: &Option<(SetBy, Vec<u32>)>, mark| {
            side.as_ref().map(|(by, numbers)| list(*by, mark, numbers))
        };
        if let Ok((held, _)) = outcome(make(&a, 'a'), make(&b, 'b'), merger, false) {
            let held: HashSet<&str> = held.split(' ').collect();
            for side in [make(&a, 'a'), make(&b, 'b')].into_iter().flatten() {
                if side.set_by == Person {
                    for row in rows(&side.entries).split_whitespace() {
                        prop_assert!(held.contains(row), "a person's row went");
                    }
                }
            }
        }
    }
}
