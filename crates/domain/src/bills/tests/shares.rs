//! What each link takes of its payment, and what is too little to close an approximate bill, as
//! whoever follows a bank's correction asks them: by the rules that bills are matched and read by.

use jiff::civil::{Date, date};

use super::Home;
use crate::bills::{BillId, BillLink, LinkBasis, is_too_little, paid_minor, shares};
use crate::ids::{PlannedItemId, TransactionId};

const NOV: Date = date(2026, 11, 1);

/// Links of one payment, each to a bill of its own.
fn links<const N: usize>(of: [(LinkBasis, i64); N]) -> [BillLink; N] {
    let transaction = TransactionId::new();
    of.map(|(basis, amount_minor)| BillLink {
        transaction,
        bill: BillId {
            item: PlannedItemId::new(),
            on: NOV,
        },
        amount_minor,
        basis,
        closes: false,
    })
}

#[test]
fn the_heaviest_word_takes_its_part_first_and_all_take_no_more_than_the_payment() {
    let of = [
        (LinkBasis::Name, 500),
        (LinkBasis::Agent, 400),
        (LinkBasis::Member, 300),
    ];
    let links = links(of);
    for (paid, takes) in [
        (2_000, [500, 400, 300]),
        (1_200, [500, 400, 300]),
        (1_199, [499, 400, 300]),
        (650, [0, 350, 300]),
        (299, [0, 0, 299]),
        (0, [0, 0, 0]),
        (i64::MIN, [0, 0, 0]),
        (i64::MAX, [500, 400, 300]),
    ] {
        let mut reversed = links;
        reversed.reverse();
        for given in [links, reversed] {
            let shares = shares(paid, &given);
            assert_eq!(links.map(|link| shares[&link.bill]), takes, "of {paid}");
        }
    }
    assert!(shares(1_000, &[]).is_empty());
}

#[test]
fn a_link_of_less_than_nothing_takes_nothing_from_the_others() {
    let links = links([(LinkBasis::Member, i64::MIN), (LinkBasis::Agent, i64::MAX)]);
    let shares = shares(i64::MAX, &links);
    assert_eq!(links.map(|link| shares[&link.bill]), [0, i64::MAX]);
}

/// What a correction takes off a bill is the difference of two shares, so they have to be what the
/// bill is read as paid by.
#[test]
fn the_shares_are_what_the_bills_are_paid() {
    for paid in [1, 40, 41, 81, 82, 100] {
        let mut home = Home::on(date(2026, 11, 10));
        let items = [40, 42].map(|amount| home.bill(amount, &[NOV]));
        let transaction = home.pay("INSURER", paid, NOV);
        for (item, amount) in items.into_iter().zip([40, 42]) {
            home.link(transaction, item, NOV, amount);
        }

        let shares = shares(paid, &home.input.links);

        assert_eq!(shares.len(), 2);
        for (bill, minor_units) in paid_minor(&home.input) {
            assert_eq!(i128::from(shares[&bill]), minor_units, "of {paid}");
        }
    }
}

/// One limit, for a new payment and for one that a bank corrected.
#[test]
fn too_little_is_what_no_name_would_link_to_an_approximate_bill() {
    for left in [1, 3, 4, 100, 1_001] {
        for paid in 1..=left {
            let mut home = Home::on(date(2026, 11, 10));
            let power = home.named("edf", left, &[NOV]);
            home.mark(power, Date::MIN, true);
            home.pay("PRLV EDF", paid, NOV);
            let is_linked = home.matches() == 1;
            assert_eq!(is_too_little(paid, left), !is_linked, "{paid} of {left}");
        }
    }
}

#[test]
fn a_quarter_of_the_most_money_there_is_can_be_told() {
    for (paid, left, is_little) in [
        (24, 100, true),
        (25, 100, false),
        (i64::MAX / 5, i64::MAX, true),
        (i64::MAX / 3, i64::MAX, false),
        (i64::MIN, i64::MAX, true),
        (i64::MAX, 1, false),
    ] {
        assert_eq!(is_too_little(paid, left), is_little, "{paid} of {left}");
    }
}
