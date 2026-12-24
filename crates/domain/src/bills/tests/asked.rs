//! The payments shown for an open bill, and why each wasn't linked (rule 5).

use jiff::civil::{Date, date};

use super::Home;
use crate::bills::NotLinked;
use crate::ids::CategoryId;

const NOV: Date = date(2026, 11, 1);

/// Electricity planned at 100 without a name, and 95 paid.
#[test]
fn a_payment_near_the_amount_is_asked_about() {
    let mut home = Home::on(date(2026, 11, 20));
    let power = home.bill(100, &[NOV]);
    let paid = home.pay("EDF", 95, date(2026, 11, 3));
    assert_eq!(home.matches(), 0);
    let caution = home.unpaid(power).unwrap();
    assert_eq!(caution.may_be_paid_by.shown.len(), 1);
    assert_eq!(caution.may_be_paid_by.shown[0].transaction, paid);
    assert_eq!(home.whys(power, NOV), [NotLinked::AmountDiffers]);
}

#[test]
fn without_the_name_it_may_be_from_half_to_double_the_amount() {
    for (amount, may_be) in [(49, false), (50, true), (200, true), (201, false)] {
        let mut home = Home::on(date(2026, 11, 20));
        let power = home.bill(100, &[NOV]);
        home.pay("SHOP", amount, NOV);
        let candidates = home.get(power, NOV).may_be_paid_by;
        assert_eq!(candidates.shown.len() == 1, may_be, "{amount}");
        // One of the category at another amount is only counted.
        assert_eq!(candidates.others, usize::from(!may_be), "{amount}");
    }
}

/// Of 100, 60 are paid: 40 are left, and a payment is compared with those.
#[test]
fn a_payment_is_compared_with_what_is_left_of_the_bill() {
    for (amount, may_be) in [
        (19, false),
        (20, true),
        (40, true),
        (80, true),
        (81, false),
        (100, false),
    ] {
        let mut home = Home::on(date(2026, 11, 20));
        let power = home.bill(100, &[NOV]);
        let part = home.pay("EDF", 60, NOV);
        home.link(part, power, NOV, 60);
        let rest = home.pay("EDF", amount, date(2026, 11, 10));
        assert_eq!(home.matches(), 0, "{amount}: a rest is asked about");
        let shown = home.get(power, NOV).may_be_paid_by.shown;
        let shown: Vec<_> = shown.iter().map(|one| one.transaction).collect();
        assert_eq!(shown == [rest], may_be, "{amount}");
    }
}

/// Another item's date in those days doesn't say why this one, long past, wasn't linked.
#[test]
fn a_bill_long_past_says_that_the_payment_is_out_of_its_days() {
    let mut home = Home::on(date(2026, 11, 20));
    let old = date(2026, 8, 1);
    let power = home.bill(100, &[old]);
    home.named("water", 100, &[NOV]);
    home.pay("SHOP", 100, NOV);
    assert_eq!(home.matches(), 0);
    assert_eq!(home.whys(power, old), [NotLinked::OutOfDays]);
}

#[test]
fn it_may_be_from_7_days_before_however_late() {
    for (paid_on, may_be) in [
        (date(2026, 10, 24), false),
        (date(2026, 10, 25), true),
        (date(2027, 6, 1), true),
    ] {
        let mut home = Home::on(date(2027, 6, 10));
        let power = home.bill(100, &[NOV]);
        home.pay("EDF", 95, paid_on);
        assert_eq!(home.whys(power, NOV).len() == 1, may_be, "{paid_on}");
    }
    let mut home = Home::on(date(2027, 6, 10));
    let power = home.bill(100, &[NOV]);
    home.pay("EDF", 100, date(2027, 6, 1));
    assert_eq!(home.whys(power, NOV), [NotLinked::OutOfDays]);
}

/// Anyone may type "EDF" for a payment, so that name offers it for the bill and links nothing. The
/// bank's own text does.
#[test]
fn a_typed_name_offers_a_payment_and_never_links_it() {
    for amount in [100, 90, 30] {
        let mut home = Home::on(date(2026, 11, 20));
        let power = home.named("edf", 100, &[NOV]);
        let paid = home.pay("EDF", amount, NOV);
        home.file(paid, None);
        let sent = home.payment(paid).words.clone();
        home.payment(paid).words = sent.clone().typed();
        assert_eq!(home.matches(), 0, "{amount} typed");
        assert_eq!(home.whys(power, NOV), [NotLinked::NoName], "{amount}");

        home.payment(paid).words = sent;
        assert_eq!(home.matches(), 1, "{amount} from the bank");
    }
}

/// A shop's payment isn't the electricity's, however near, once the electricity has a name. It is
/// still shown, since a bank may change its texts.
#[test]
fn a_payment_without_the_name_is_never_linked_and_says_so() {
    let mut home = Home::on(date(2026, 11, 20));
    let power = home.named("edf", 100, &[NOV]);
    home.pay("SHOP", 100, NOV);
    assert_eq!(home.matches(), 0);
    assert_eq!(home.whys(power, NOV), [NotLinked::NoName]);
}

#[test]
fn the_name_is_enough_at_any_amount_and_in_any_category() {
    let mut home = Home::on(date(2026, 11, 20));
    let power = home.named("edf", 100, &[NOV]);
    let paid = home.pay("EDF", 900, NOV);
    home.file(paid, Some(CategoryId::new()));
    assert_eq!(home.whys(power, NOV), [NotLinked::AmountDiffers]);
}

#[test]
fn the_five_closest_are_shown_and_the_others_counted() {
    let mut home = Home::on(date(2026, 11, 20));
    let power = home.bill(100, &[NOV]);
    let near: Vec<_> = [130, 98, 60, 105, 90, 110, 101]
        .into_iter()
        .map(|amount| home.pay("SHOP", amount, NOV))
        .collect();
    home.pay("SHOP", 900, NOV);
    let elsewhere = home.pay("SHOP", 100, NOV);
    home.file(elsewhere, Some(CategoryId::new()));
    let candidates = home.get(power, NOV).may_be_paid_by;
    let shown: Vec<_> = candidates.shown.iter().map(|one| one.transaction).collect();
    assert_eq!(shown, [near[6], near[1], near[3], near[4], near[5]]);
    assert_eq!(candidates.others, 3, "130, 60 and 900");
}

#[test]
fn a_refused_or_linked_payment_is_never_offered() {
    let mut home = Home::on(date(2026, 11, 20));
    let (power, water) = (home.bill(100, &[NOV]), home.bill(90, &[NOV]));
    let paid = home.pay("EDF", 95, NOV);
    home.refuse(paid, water);
    assert_eq!(home.whys(power, NOV).len(), 1);
    assert_eq!(home.whys(water, NOV), []);
    home.link(paid, water, NOV, 95);
    assert_eq!(home.whys(power, NOV), []);
}

#[test]
fn a_possible_duplicate_is_asked_about() {
    let mut home = Home::on(date(2026, 11, 20));
    let rent = home.bill(1_000, &[NOV]);
    let paid = home.pay("TRANSFER", 1_000, NOV);
    home.payment(paid).may_be_duplicate = true;
    assert_eq!(home.matches(), 0);
    assert_eq!(home.whys(rent, NOV), [NotLinked::MayBeDuplicate]);
}

#[test]
fn a_bill_that_is_closed_offers_nothing() {
    let mut home = Home::on(date(2026, 11, 20));
    let rent = home.bill(1_000, &[NOV]);
    home.pay("TRANSFER", 1_000, NOV);
    home.pay("SHOP", 990, NOV);
    home.matches();
    let candidates = home.get(rent, NOV).may_be_paid_by;
    assert_eq!((candidates.shown.len(), candidates.others), (0, 0));
}
