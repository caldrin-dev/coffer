//! Which payment coffer links by itself, and to which date (rule 4, and the shapes of §9).

use jiff::civil::{Date, date};

use super::Home;
use crate::bills::{BillSaid, BillState, LinkBasis, NotLinked, Weight, match_payments};
use crate::ids::{CategoryId, PlannedItemId};
use crate::money::{Currency, Money};

const SEP: Date = date(2026, 9, 1);
const OCT: Date = date(2026, 10, 1);
const NOV: Date = date(2026, 11, 1);
const DEC: Date = date(2026, 12, 1);

/// Rent of 1,000 on the 1st with a name, paid on `days`.
fn rent(day: Date, days: &[Date]) -> (Home, PlannedItemId) {
    let mut home = Home::on(day);
    let rent = home.named("landlord", 1_000, &[SEP, OCT, NOV, DEC]);
    for &paid_on in days {
        home.pay("LANDLORD", 1_000, paid_on);
    }
    home.matches();
    (home, rent)
}

/// The dates still open on the home's day.
fn open(home: &Home) -> Vec<Date> {
    let bills = home.bills();
    let open = bills.iter().filter(|bill| bill.state == BillState::Open);
    open.map(|bill| bill.id.on).collect()
}

#[test]
fn a_missed_rent_stays_held_because_a_later_one_was_paid() {
    let (home, rent) = rent(date(2026, 11, 30), &[OCT, NOV]);
    assert_eq!(open(&home), [SEP]);
    assert_eq!(home.get(rent, SEP).held_minor, 1_000, "90 days old");
}

#[test]
fn a_payment_near_no_open_date_pays_the_oldest() {
    let (home, _) = rent(date(2026, 11, 30), &[OCT, NOV, date(2026, 11, 15)]);
    assert_eq!(open(&home), []);
}

#[test]
fn a_payment_near_the_next_date_pays_that_one() {
    let early = date(2026, 11, 26);
    let (home, rent) = rent(date(2026, 11, 30), &[OCT, NOV, early]);
    assert_eq!(home.get(rent, DEC).state, BillState::Paid);
    assert_eq!(open(&home), [SEP]);
    // December's own payment then closes September.
    let (home, _) = self::rent(date(2026, 12, 20), &[OCT, NOV, early, DEC]);
    assert_eq!(open(&home), []);
    // Without it 1,000 are owed, and held under September's name.
    let (mut home, rent) = self::rent(date(2026, 12, 20), &[OCT, NOV, early]);
    assert_eq!(home.held_on(date(2026, 12, 20)), 1_000);
    assert_eq!(home.get(rent, SEP).held_minor, 1_000);
}

#[test]
fn with_two_open_the_first_payment_pays_the_nearest_and_the_second_the_other() {
    let days = [OCT, date(2026, 11, 15), date(2026, 11, 20)];
    let (home, _) = rent(date(2026, 11, 30), &days);
    let paid: Vec<_> = home.input.links.iter().map(|link| link.bill.on).collect();
    assert_eq!(paid, [OCT, NOV, SEP]);
}

/// Loan 950, rent and roof 1,000: each payment of 1,000 could be the rent or the roof, even
/// before the roof's own days begin.
#[test]
fn one_amount_on_two_items_is_never_linked_by_amount() {
    let mut home = Home::on(date(2026, 11, 7));
    let october = date(2026, 10, 5);
    let november = date(2026, 11, 5);
    home.bill(950, &[october, november]);
    let rent = home.bill(1_000, &[october, november]);
    home.bill(1_000, &[date(2026, 10, 31)]);
    for day in [23, 28, 31] {
        home.pay("TRANSFER", 1_000, date(2026, 10, day));
    }
    assert_eq!(home.held_on(date(2026, 11, 7)), 4_900);
    assert_eq!(home.input.links, []);
    assert_eq!(home.whys(rent, october), [NotLinked::SeveralBills; 3]);
}

/// How far ahead the dates given reach changes nothing, and neither does a yearly bill of that
/// amount in another season.
#[test]
fn another_items_date_blocks_an_amount_from_60_days_before_the_payment_to_60_after() {
    for (roof_on, is_linked) in [
        (date(2026, 9, 1), true),
        (date(2026, 9, 2), false),
        (date(2026, 12, 31), false),
        (date(2027, 1, 1), true),
    ] {
        let mut home = Home::on(date(2026, 11, 10));
        home.bill(1_000, &[NOV]);
        home.bill(1_000, &[roof_on]);
        home.pay("TRANSFER", 1_000, NOV);
        assert_eq!(home.matches() == 1, is_linked, "a roof on {roof_on}");
    }
}

#[test]
fn a_refusal_leaves_the_amount_to_the_other_item() {
    let mut home = Home::on(date(2026, 10, 20));
    let on = date(2026, 10, 5);
    let (rent, roof) = (home.bill(1_000, &[on]), home.bill(1_000, &[on]));
    let paid = home.pay("TRANSFER", 1_000, on);
    assert_eq!(home.matches(), 0);
    home.refuse(paid, roof);
    assert_eq!(home.matches(), 1);
    assert_eq!(home.get(rent, on).state, BillState::Paid);
}

#[test]
fn a_day_early_counts_as_two_days_late() {
    let weeks = [date(2026, 10, 1), date(2026, 10, 8)];
    // 4 late against 3 early, then 5 against 2.
    for (paid_on, pays) in [(date(2026, 10, 5), weeks[0]), (date(2026, 10, 6), weeks[1])] {
        let mut home = Home::on(date(2026, 10, 10));
        home.bill(60, &weeks);
        let paid = home.pay("CLEANER", 60, paid_on);
        home.matches();
        assert_eq!(home.pays(paid), [pays], "paid on {paid_on}");
    }
}

#[test]
fn an_exact_amount_is_linked_from_7_days_before_to_60_after() {
    for (paid_on, is_linked) in [
        (date(2026, 8, 24), false),
        (date(2026, 8, 25), true),
        (date(2026, 10, 31), true),
        (date(2026, 11, 1), false),
    ] {
        let mut home = Home::on(date(2026, 11, 30));
        home.bill(1_000, &[SEP]);
        home.pay("TRANSFER", 1_000, paid_on);
        assert_eq!(home.matches() == 1, is_linked, "paid on {paid_on}");
    }
}

#[test]
fn an_exact_amount_needs_the_category_or_none_yet_the_currency_and_the_cent() {
    let linked = |change: fn(&mut Home)| {
        let mut home = Home::on(DEC);
        home.bill(1_000, &[NOV]);
        home.pay("TRANSFER", 1_000, NOV);
        change(&mut home);
        home.matches() == 1
    };
    assert!(linked(|_| ()));
    assert!(linked(
        |home| home.input.payments[0].parts[0].category = None
    ));
    assert!(!linked(|home| {
        home.input.payments[0].parts[0].category = Some(CategoryId::new());
    }));
    assert!(!linked(
        |home| home.input.payments[0].amount.minor_units = 999
    ));
    assert!(!linked(|home| {
        let currency = Currency::parse("EUR").unwrap();
        home.input.payments[0].amount.currency = currency;
    }));
    assert!(!linked(
        |home| home.input.payments[0].may_be_duplicate = true
    ));
    assert!(!linked(
        |home| home.input.items[0].paid_outside_from = Some(OCT)
    ));
    assert!(!linked(|home| home.input.items[0].owed_from = DEC));
    assert!(!linked(|home| {
        let item = home.input.items[0].item;
        home.confirm(item, "landlord", false);
    }));
}

/// The name of a paused item keeps its payment from passing for another bill of that amount.
#[test]
fn a_payment_with_a_name_is_no_other_items_by_its_amount() {
    let mut home = Home::on(DEC);
    home.named("gym", 4_000, &[]);
    let phone = home.bill(4_000, &[NOV]);
    home.pay("GYM", 4_000, NOV);
    assert_eq!(home.matches(), 0);
    assert_eq!(home.whys(phone, NOV), [NotLinked::SeveralBills]);
}

/// Of a rent of 1,000, 999 are paid: 1 stays held and said. More than the rent closes it.
#[test]
fn a_bill_closes_once_its_full_amount_is_paid() {
    for (paid, state, left) in [
        (800, BillState::Open, 200),
        (920, BillState::Open, 80),
        (999, BillState::Open, 1),
        (1_000, BillState::Paid, 0),
        (1_050, BillState::Paid, 0),
    ] {
        let mut home = Home::on(date(2026, 11, 10));
        let rent = home.named("landlord", 1_000, &[NOV]);
        home.pay("LANDLORD", paid, NOV);
        home.matches();
        let bill = home.get(rent, NOV);
        assert_eq!((bill.state, bill.left_minor), (state, left), "{paid} paid");
        assert_eq!(bill.paid_minor, paid);
        assert_eq!(bill.held_minor, left);
        assert_eq!(home.unpaid(rent).is_some(), state == BillState::Open);
    }
}

#[test]
fn that_was_all_closes_a_bill_paid_in_part_and_no_other() {
    let mut home = Home::on(date(2026, 11, 10));
    let rent = home.named("landlord", 1_000, &[NOV]);
    home.say(rent, NOV, BillSaid::PaidInFull);
    assert_eq!(home.get(rent, NOV).held_minor, 1_000);
    home.pay("LANDLORD", 800, NOV);
    home.matches();
    assert_eq!(home.get(rent, NOV).state, BillState::Paid);
}

/// Electricity planned at 100, debits of 80, 95, 138 and 201.
#[test]
fn a_name_pays_up_to_twice_the_bill() {
    for (paid, is_linked) in [
        (80, true),
        (95, true),
        (138, true),
        (200, true),
        (201, false),
    ] {
        let mut home = Home::on(date(2026, 11, 10));
        let power = home.named("edf", 100, &[NOV]);
        home.pay("PRLV EDF", paid, NOV);
        assert_eq!(home.matches() == 1, is_linked, "{paid} paid");
        if !is_linked {
            assert_eq!(home.whys(power, NOV), [NotLinked::AmountDiffers]);
        }
    }
}

#[test]
fn the_rest_of_a_bill_is_paid_by_at_most_a_tenth_more() {
    for (paid, is_linked) in [(50, true), (200, true), (220, true), (221, false)] {
        let mut home = Home::on(date(2026, 11, 20));
        home.named("landlord", 1_000, &[NOV]);
        home.pay("LANDLORD", 800, NOV);
        home.pay("LANDLORD", paid, date(2026, 11, 15));
        assert_eq!(home.matches() == 2, is_linked, "{paid} paid");
    }
}

/// A rent of 1,000 of which 800 were paid on 1 September. 200 on 26 September are its rest, though
/// 1 October is nearer.
#[test]
fn a_payment_pays_the_date_whose_rest_it_fits_before_the_nearest() {
    for (paid, pays) in [(200, SEP), (190, SEP), (220, SEP), (221, OCT), (1_000, OCT)] {
        let mut home = Home::on(date(2026, 9, 30));
        home.named("landlord", 1_000, &[SEP, OCT]);
        home.pay("LANDLORD", 800, SEP);
        let rest = home.pay("LANDLORD", paid, date(2026, 9, 26));
        home.matches();
        assert_eq!(home.pays(rest), [pays], "{paid} paid");
    }
}

/// Of the dates it fits, the one it is the rest of to the cent. Of those it only pays a part of,
/// never one it is too much for.
#[test]
fn a_payment_fits_to_the_cent_first_and_pays_a_part_last() {
    let weeks = [date(2026, 10, 1), date(2026, 10, 8)];
    for (amounts, pays) in [
        ([110, 100], weeks[1]),
        ([110, 105], weeks[0]),
        ([40, 200], weeks[1]),
    ] {
        let mut home = Home::on(date(2026, 10, 10));
        let item = home.named("cleaner", 100, &weeks);
        for (due, amount) in home.item(item).dates.iter_mut().zip(amounts) {
            due.amount.minor_units = amount;
        }
        let paid = home.pay("CLEANER", 100, date(2026, 10, 2));
        home.matches();
        assert_eq!(home.pays(paid), [pays], "{amounts:?}");
    }
}

#[test]
fn a_biller_that_also_sells_pays_within_a_tenth_and_in_those_days() {
    for (paid, paid_on, why) in [
        (90, NOV, None),
        (110, NOV, None),
        (89, NOV, Some(NotLinked::AlsoSells)),
        (111, NOV, Some(NotLinked::AlsoSells)),
        (100, date(2026, 12, 31), None),
        (100, date(2027, 1, 1), Some(NotLinked::OutOfDays)),
    ] {
        let mut home = Home::on(date(2027, 1, 10));
        let films = home.bill(100, &[NOV]);
        home.confirm(films, "amazon", true);
        home.pay("AMAZON", paid, paid_on);
        assert_eq!(home.matches() == 1, why.is_none(), "{paid} on {paid_on}");
        let whys = home.whys(films, NOV);
        assert_eq!(whys, why.into_iter().collect::<Vec<_>>());
    }
}

/// Nobody weakens a name by adding another to the bill: "edf" still pays a part when "edf clients",
/// who also sells other things, fits the payment too.
#[test]
fn a_plain_name_holds_whatever_another_says() {
    for (names, is_linked) in [
        (vec![("edf", false)], true),
        (vec![("edf", false), ("edf clients", true)], true),
        (vec![("edf clients", true), ("edf", false)], true),
        (vec![("edf clients", true)], false),
        // A name that doesn't fit says nothing of the payment.
        (vec![("edf clients", true), ("engie", false)], false),
    ] {
        let mut home = Home::on(date(2026, 11, 10));
        let power = home.bill(100, &[NOV]);
        for (name, sells_more) in &names {
            home.confirm(power, name, *sells_more);
        }
        home.pay("EDF CLIENTS PARTICULIERS", 60, NOV);
        assert_eq!(home.matches() == 1, is_linked, "{names:?}");
    }
}

/// When a member's name fits the payment, only members' names say whether the biller also sells
/// other things, whatever the order. Otherwise the agents' do.
#[test]
fn an_agents_name_says_nothing_beside_a_members() {
    let (member, agent) = (true, false);
    for (names, is_linked) in [
        ([("edf", true, member), ("clients", false, agent)], false),
        ([("clients", false, agent), ("edf", true, member)], false),
        ([("edf", false, member), ("clients", true, agent)], true),
        ([("edf", true, member), ("clients", false, member)], true),
        // The member's doesn't fit.
        ([("engie", true, member), ("clients", false, agent)], true),
        ([("engie", false, member), ("clients", true, agent)], false),
    ] {
        let mut home = Home::on(date(2026, 11, 10));
        let power = home.bill(100, &[NOV]);
        for (words, sells_more, is_a_members) in names {
            let name = crate::bills::BillName::new(words, sells_more).unwrap();
            let name = if is_a_members {
                name.of_a_member()
            } else {
                name
            };
            home.item(power).names.push(name);
        }
        home.pay("EDF CLIENTS PARTICULIERS", 60, NOV);
        assert_eq!(home.matches() == 1, is_linked, "{names:?}");
    }
}

/// Two bills of one biller at 40 and 42, and a payment of 41.
#[test]
fn a_name_of_two_items_pays_only_the_exact_amount_of_one() {
    for (amounts, is_linked) in [([40, 41], true), ([40, 42], false), ([41, 41], false)] {
        let mut home = Home::on(date(2026, 11, 10));
        let bills = amounts.map(|amount| home.named("orange", amount, &[NOV]));
        let paid = home.pay("ORANGE", 41, NOV);
        assert_eq!(home.matches() == 1, is_linked, "{amounts:?}");
        if is_linked {
            assert_eq!(home.input.links[0].bill.item, bills[1]);
        } else {
            for bill in bills {
                assert_eq!(home.whys(bill, NOV), [NotLinked::SeveralBills]);
            }
            // The answer says which.
            home.link(paid, bills[0], NOV, 41);
            assert_eq!(home.get(bills[0], NOV).state, BillState::Paid);
            assert_eq!(home.get(bills[1], NOV).state, BillState::Open);
        }
    }
}

/// A phone and a tablet of 41 both under "orange", the phone under "sosh" too. The second payment
/// closes the phone, which leaves only the tablet for the first.
#[test]
fn a_link_can_leave_one_bill_for_an_earlier_payment() {
    let mut home = Home::on(date(2026, 11, 10));
    let phone = home.named("orange", 41, &[NOV]);
    home.confirm(phone, "sosh", false);
    let tablet = home.named("orange", 41, &[NOV]);
    home.pay("ORANGE", 41, NOV);
    home.pay("SOSH", 41, date(2026, 11, 2));
    assert_eq!(home.matches(), 2);
    let paid: Vec<_> = home.input.links.iter().map(|one| one.bill.item).collect();
    assert_eq!(paid, [phone, tablet]);
}

#[test]
fn a_link_says_on_what_it_rests_and_for_how_much() {
    let mut home = Home::on(date(2026, 11, 10));
    home.named("edf", 100, &[NOV]);
    home.bill(1_000, &[NOV]);
    home.pay("EDF", 138, NOV);
    home.pay("TRANSFER", 1_000, NOV);
    home.matches();
    let links = home.input.links.iter();
    let links: Vec<_> = links.map(|link| (link.basis, link.amount_minor)).collect();
    assert_eq!(links, [(LinkBasis::Name, 138), (LinkBasis::Exact, 1_000)]);
}

#[test]
fn a_payment_after_the_day_isnt_read() {
    let (mut home, rent) = rent(date(2026, 9, 10), &[date(2026, 9, 20)]);
    assert_eq!(home.get(rent, SEP).state, BillState::Open);
    home.input.day = date(2026, 9, 20);
    assert_eq!(home.matches(), 1);
}

#[test]
fn a_failing_item_gets_no_link_and_a_payment_with_its_name_waits() {
    let mut home = Home::on(date(2027, 3, 1));
    let rent = home.named("landlord", 1_000, &[NOV]);
    let roof = home.bill(700, &[NOV]);
    home.pay("LANDLORD", 1_000, NOV);
    home.pay("ROOFER", 700, NOV);
    for item in [rent, roof] {
        home.item(item).matching_failed = true;
    }
    assert_eq!(match_payments(&home.input), []);
    for (item, held) in [(rent, 1_000), (roof, 700)] {
        assert_eq!(home.get(item, NOV).held_minor, held, "120 days old");
        assert_eq!(home.whys(item, NOV)[0], NotLinked::NotMatchedYet);
    }
}

/// A rent of 1,000 linked, and said not to be paid by that payment: with the link still there, it
/// is held in full unless the link is the heavier word or as heavy.
#[test]
fn a_refusal_takes_off_a_link_that_is_a_lighter_word() {
    use LinkBasis::{Agent, Exact, Member, Name};
    for (basis, by, held) in [
        (Exact, Weight::Agent, 1_000),
        (Name, Weight::Agent, 1_000),
        (Name, Weight::Member, 1_000),
        (Agent, Weight::Agent, 0),
        (Agent, Weight::Member, 1_000),
        (Member, Weight::Agent, 0),
        (Member, Weight::Member, 0),
    ] {
        let mut home = Home::on(date(2026, 11, 10));
        let rent = home.named("landlord", 1_000, &[NOV]);
        let paid = home.pay("LANDLORD", 1_000, NOV);
        home.link(paid, rent, NOV, 1_000);
        home.input.links[0].basis = basis;
        home.refuse(paid, rent);
        home.input.refusals[0].by = by;
        home.say(rent, NOV, BillSaid::StillOwed);
        assert_eq!(home.matches(), 0);
        let bill = home.get(rent, NOV);
        assert_eq!(bill.held_minor, held, "{basis:?}, refused by {by:?}");
        assert_eq!(bill.may_be_paid_by.shown, [], "never offered again");
    }
}

/// An agent and a member linked the same payment, each to another bill: the member's stands.
#[test]
fn the_heaviest_word_about_a_payment_counts_first() {
    let mut home = Home::on(date(2026, 11, 10));
    let (phone, water) = (home.bill(100, &[NOV]), home.bill(100, &[NOV]));
    let paid = home.pay("TRANSFER", 100, NOV);
    home.link(paid, phone, NOV, 100);
    home.input.links[0].basis = LinkBasis::Agent;
    home.link(paid, water, NOV, 100);
    assert_eq!(home.get(water, NOV).state, BillState::Paid);
    assert_eq!(home.get(phone, NOV).state, BillState::Open);
}

/// A phone and a tablet of 41 under one name, and the payment isn't the phone's.
#[test]
fn a_refusal_leaves_the_name_to_the_other_item() {
    let mut home = Home::on(date(2026, 11, 10));
    let [phone, tablet] = [41, 41].map(|amount| home.named("orange", amount, &[NOV]));
    let paid = home.pay("ORANGE", 41, NOV);
    home.refuse(paid, phone);
    assert_eq!(home.matches(), 1);
    assert_eq!(home.get(tablet, NOV).state, BillState::Paid);
}

#[test]
fn a_name_pays_no_bill_in_another_currency() {
    let mut home = Home::on(date(2026, 11, 10));
    home.named("landlord", 1_000, &[NOV]);
    let paid = home.pay("LANDLORD", 1_000, NOV);
    home.payment(paid).amount.currency = Currency::parse("EUR").unwrap();
    assert_eq!(home.matches(), 0);
}

/// Another item of that amount, always paid where coffer can't see, can't be what was paid here.
#[test]
fn an_item_paid_outside_leaves_the_amount_to_another() {
    let mut home = Home::on(date(2026, 11, 10));
    let rent = home.bill(1_000, &[NOV]);
    let cash = home.bill(1_000, &[NOV]);
    home.pay("TRANSFER", 1_000, NOV);
    assert_eq!(home.matches(), 0);
    home.item(cash).paid_outside_from = Some(OCT);
    assert_eq!(home.matches(), 1);
    assert_eq!(home.get(rent, NOV).state, BillState::Paid);
}

/// 1,000 of which 400 are filed elsewhere aren't all the rent's.
#[test]
fn an_exact_amount_needs_all_its_parts_in_the_category() {
    for (elsewhere, linked) in [(Some(CategoryId::new()), 0), (None, 1)] {
        let mut home = Home::on(date(2026, 11, 10));
        let rent = home.bill(1_000, &[NOV]);
        let paid = home.pay("TRANSFER", 1_000, NOV);
        let mut parts = [home.payment(paid).parts[0]; 2];
        (parts[0].amount_minor, parts[1].amount_minor) = (600, 400);
        parts[1].category = elsewhere;
        home.payment(paid).parts = parts.to_vec();
        assert_eq!(home.matches(), linked);
        assert_eq!(home.whys(rent, NOV).len(), 1 - linked, "it is offered");
    }
}

/// Two halves of one bill are listed the same way whatever order they are given in.
#[test]
fn a_bills_payments_have_a_fixed_order() {
    let mut home = Home::on(date(2026, 11, 10));
    let rent = home.bill(1_000, &[NOV]);
    for _ in 0..2 {
        let paid = home.pay("TRANSFER", 500, NOV);
        home.link(paid, rent, NOV, 500);
    }
    let listed = home.get(rent, NOV).payments;
    home.input.links.reverse();
    assert_eq!(home.get(rent, NOV).payments, listed);
}

/// A bill planned in dollars isn't paid by a link from a payment in euros.
#[test]
fn a_link_in_another_currency_leaves_the_bill_open() {
    let mut home = Home::on(date(2026, 11, 10));
    let rent = home.bill(1_000, &[NOV]);
    let paid = home.pay("LANDLORD", 1_000, NOV);
    home.payment(paid).amount = Money {
        minor_units: 1_000,
        currency: Currency::parse("EUR").unwrap(),
    };
    home.link(paid, rent, NOV, 1_000);
    assert_eq!(home.get(rent, NOV).held_minor, 1_000);
}
