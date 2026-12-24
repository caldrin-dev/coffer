//! What one id in two accounts of a bank says.

use jiff::civil::{Date, date};

use super::super::{Listing, is_same_purchase};

const DAY: Date = date(2026, 10, 9);

fn listing(posted_on: Date, amount_minor: i64, description: &str) -> Listing<'_> {
    Listing {
        posted_on,
        amount_minor,
        description,
    }
}

#[test]
fn an_id_names_one_purchase_only_near_in_days_and_alike() {
    let earlier = listing(DAY, -5_000, "HARBOR TABLE 12");
    let cases = [
        ("unchanged", DAY, -5_000, "HARBOR TABLE 12", true),
        ("posted in other words", DAY, -5_000, "HT GMBH", true),
        ("posted with a tip", DAY, -5_900, "HARBOR TABLE", true),
        (
            "four days on",
            date(2026, 10, 13),
            -5_000,
            "HARBOR TABLE",
            true,
        ),
        (
            "five days on",
            date(2026, 10, 14),
            -5_000,
            "HARBOR TABLE",
            false,
        ),
        (
            "five days before",
            date(2026, 10, 4),
            -5_000,
            "HARBOR TABLE",
            false,
        ),
        ("neither", DAY, -5_100, "CORNER COFFEE", false),
        ("another amount", DAY, -300, "HARBOR TABLE", false),
        ("the other way", DAY, 5_000, "HARBOR TABLE", false),
    ];
    for (case, on, amount, words, same) in cases {
        let later = listing(on, amount, words);
        assert_eq!(is_same_purchase(&earlier, &later), same, "{case}");
    }
}

#[test]
fn two_without_words_are_one_only_by_the_amount() {
    let earlier = listing(DAY, -5_000, "12 34");
    assert!(is_same_purchase(&earlier, &listing(DAY, -5_000, "56")));
    assert!(!is_same_purchase(&earlier, &listing(DAY, -5_100, "12 34")));
}
