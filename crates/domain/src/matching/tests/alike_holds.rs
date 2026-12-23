//! Holds of one shop and one day that a posted record could each have been.

use super::{Incoming, MOST_CANDIDATES, flagged, hold, place, posted};

#[test]
fn a_bill_that_two_holds_of_one_day_fit_is_a_question() {
    let bill = posted("a", 5, -11_500, "HARBOR TABLE");
    let amounts = [
        ("two amounts", [-10_000, -10_500]),
        ("one amount", [-10_000, -10_000]),
    ];
    for (case, amounts) in amounts {
        let holds = amounts.map(|amount| hold(5, amount, "HARBOR TABLE"));
        let placed = place(std::slice::from_ref(&bill), &holds);
        let both = [flagged(&[&holds[0], &holds[1]])];
        assert!(placed == both, "{case}: not a question about both");
    }
}

/// The nearest in amount, as many as a transaction is flagged with.
#[test]
fn a_bill_that_many_holds_of_one_day_fit_is_flagged_with_the_most_there_may_be() {
    let holds: Vec<_> = (-10_029..=-10_000)
        .map(|amount| hold(5, amount, "HARBOR TABLE"))
        .collect();
    let bill: Incoming = posted("a", 5, -11_500, "HARBOR TABLE");
    let nearest: Vec<_> = holds.iter().take(MOST_CANDIDATES).collect();
    let placed = place(&[bill], &holds);
    assert!(
        placed == [flagged(&nearest)],
        "not flagged with the nearest"
    );
}
