//! What was told apart from something pairs with nothing by its looks: whoever would have
//! joined is flagged instead.

use super::super::{ByLooks, Candidate, Incoming, place};
use super::{flagged, hold, join, known, new, posted};

fn told_apart(candidate: Candidate) -> Candidate {
    Candidate {
        by_looks: ByLooks::Asks,
        ..candidate
    }
}

fn of_one_told_apart(record: Incoming) -> Incoming {
    Incoming {
        by_looks: ByLooks::Asks,
        ..record
    }
}

#[test]
fn a_pair_that_would_have_joined_is_a_question() {
    let fare = || posted("a", 5, -290, "METRO FARE");
    let tipped = || posted("a", 5, -4_600, "BISTRO CENTRAL");
    let cases = [
        ("M3", fare(), known(6, -290, "METRO FARE")),
        ("M4", tipped(), hold(5, -4_000, "BISTRO CENTRAL")),
        ("M5", fare(), known(6, -290, "TICKETS")),
    ];
    for (rule, record, shown) in cases {
        let joined = place(std::slice::from_ref(&record), std::slice::from_ref(&shown));
        assert_eq!(joined, [join(&shown)], "{rule}");

        let one = of_one_told_apart(record.clone());
        let asked = place(&[one], std::slice::from_ref(&shown));
        assert_eq!(asked, [flagged(&[&shown])], "{rule}, the record");

        let shown = told_apart(shown);
        let asked = place(&[record], std::slice::from_ref(&shown));
        assert_eq!(asked, [flagged(&[&shown])], "{rule}, the transaction");
    }
}

#[test]
fn the_pair_already_answered_is_no_question() {
    let shown = told_apart(known(5, -290, "METRO FARE"));
    let mut record = of_one_told_apart(posted("a", 5, -290, "METRO FARE"));
    record.apart = vec![shown.transaction];
    assert_eq!(place(&[record], &[shown]), [new()]);
}

/// The next best doesn't take what the question is about, or there would be nothing left to
/// ask and two transactions of one purchase.
#[test]
fn nothing_else_takes_what_is_asked_about() {
    let shown = known(5, -290, "METRO FARE");
    let own = of_one_told_apart(posted("a", 5, -290, "METRO FARE"));
    let next = posted("b", 7, -290, "TICKETS");
    let placed = place(&[own, next], std::slice::from_ref(&shown));
    assert_eq!(placed, [flagged(&[&shown]), flagged(&[&shown])]);
}

#[test]
fn the_others_still_find_theirs() {
    let (first, second) = (known(5, -290, "METRO FARE"), known(9, -290, "METRO FARE"));
    let own = of_one_told_apart(posted("a", 5, -290, "METRO FARE"));
    let next = posted("b", 9, -290, "METRO FARE");
    let placed = place(&[own, next], &[first.clone(), second.clone()]);
    assert_eq!(placed, [flagged(&[&first]), join(&second)]);
}
