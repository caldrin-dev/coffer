//! A budget that repeats less often than monthly is over for its whole period, and the list speaks
//! only of what this month's spending added to that (money redesign §10.6).

use jiff::civil::{Date, date};

use super::super::shares_agree::buckets_of;
use super::super::{month, quarterly};
use super::properties::{last_months_buckets, overspends};
use super::{TODAY, at, d, flexible, look, spend};
use super::{from_item, id};
use crate::forecast::tests::{monthly, paid_on, usd, with_cover_months};
use crate::forecast::{Buckets, CoverInput, ForecastInput, ItemInput, LookEntry};
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::{CoverSource, MonthSpan, SettlementKind};

const IN_OCTOBER: Date = date(2026, 10, 9);

/// Clothes of 3 from October, on which `october` and `november` were spent, and `free` left.
fn clothes(october: i64, november: i64, free: i64) -> (ItemInput, ForecastInput) {
    let clothes = quarterly(date(2026, 10, 1), CategoryId::new());
    let category = clothes.category.unwrap();
    let rows = [
        paid_on(category, d(october), IN_OCTOBER),
        spend(&clothes, d(november)),
    ];
    let input = at(TODAY, d(free), std::slice::from_ref(&clothes), &rows);
    (clothes, input)
}

/// What the only overspend is listed at and what of it needs a source.
fn listed(input: &ForecastInput) -> Option<[Money; 2]> {
    let found = overspends(look(input));
    assert!(found.len() <= 1, "listed twice");
    found.first().map(|one| [one.over, one.rest])
}

#[test]
fn only_what_this_month_added_is_listed() {
    for (case, october, november, over) in [
        ("over last month and nothing since", 5, 0, None),
        ("over last month and more since", 5, 4, Some(4)),
        ("within last month and over since", 2, 4, Some(3)),
        ("over last month and a refund since", 5, -1, None),
    ] {
        let (_, input) = clothes(october, november, 1_000);
        let wanted = over.map(|over| [d(over), d(0)]);
        assert_eq!(listed(&input), wanted, "{case}");
    }
}

/// Clothes of 300 a quarter from October, a bill of 100 in their category dated 15 October and
/// settled as paid, 400 bought in October and 50 in November. A payment of 100 on 2 November turns
/// out to be that bill: October's purchases all count on the clothes, so October is over by 100
/// more. That is last month's, which its bucket shows: this month added the same 50 either way.
#[test]
fn a_late_payment_raises_last_months_overspend_and_not_the_list() {
    let category = CategoryId::new();
    let clothes = quarterly(date(2026, 10, 1), category);
    let mut bill = monthly("Bill", usd(100), date(2026, 10, 15), category);
    bill.settled.insert(month(IN_OCTOBER), SettlementKind::Paid);
    let mut rows = vec![
        paid_on(category, usd(400), IN_OCTOBER),
        spend(&clothes, usd(50)),
    ];
    for (case, payment, october, november) in [
        ("before the payment", None, 0, 50),
        ("after it", Some(date(2026, 11, 2)), 100, 150),
    ] {
        rows.extend(payment.map(|on| paid_on(category, usd(100), on)));
        let items = [clothes.clone(), bill.clone()];
        let input = at(TODAY, usd(1_000), &items, &rows);
        let over = |answer: Buckets| {
            let mut buckets = answer.buckets.into_iter();
            buckets
                .find(|one| one.item == id(&clothes))
                .map(|one| one.over)
        };
        let last_month = over(last_months_buckets(&input));
        assert_eq!(last_month, Some(usd(october)), "{case}");
        assert_eq!(over(buckets_of(&input)), Some(usd(november)), "{case}");
        assert_eq!(listed(&input), Some([usd(50), usd(0)]), "{case}");
    }
}

/// Nothing is free, so all of this month's 4 are asked for, and none of last month's 2. A cover
/// from the hobbies takes what it gives off those 4.
#[test]
fn a_cover_of_this_month_comes_off_what_it_added() {
    let (clothes, mut input) = clothes(5, 4, -4);
    let hobbies = flexible("Hobbies", d(10));
    input.items.push(hobbies.clone());
    input.accounts[0].balance.as_mut().unwrap().minor_units += d(10).minor_units;
    assert_eq!(listed(&input), Some([d(4), d(4)]));
    for (gives, left) in [(3, Some([d(1), d(1)])), (4, None)] {
        let covers = vec![from_item(&hobbies, &clothes, d(gives).minor_units)];
        let input = with_cover_months(ForecastInput {
            covers,
            ..input.clone()
        });
        assert_eq!(listed(&input), left, "{gives} covered");
    }
}

/// The hobbies gave the 4 that November added to October's 2. Of those 4, what is refunded since
/// is not needed: a cover never pays for what last month was over by.
#[test]
fn a_cover_of_this_month_never_pays_for_last_month() {
    for (refunded, wanted) in [(0, None), (1, Some(1)), (4, Some(4)), (5, Some(4))] {
        let (clothes, mut input) = clothes(5, 4 - refunded, 1_000);
        let hobbies = flexible("Hobbies", d(10));
        input.items.push(hobbies.clone());
        let cover = from_item(&hobbies, &clothes, d(4).minor_units);
        input.covers = vec![cover];
        let unused = look(&with_cover_months(input))
            .into_iter()
            .find_map(|entry| match entry {
                LookEntry::CoverNotNeeded { unused, .. } => Some(unused),
                _ => None,
            });
        assert_eq!(unused, wanted.map(d), "{refunded} refunded");
    }
}

/// Whether free money absorbed October's 2 or nothing was free, they are last month's: of the 4
/// given for November's, the 1 refunded is not needed, and the list asks for none of the 2.
#[test]
fn last_month_is_the_same_absorbed_by_free_money_or_not() {
    for (case, free) in [("absorbed", 1_000), ("nothing free", -4)] {
        let (clothes, mut input) = clothes(5, 3, free);
        let hobbies = flexible("Hobbies", d(10));
        input.items.push(hobbies.clone());
        input.accounts[0].balance.as_mut().unwrap().minor_units += d(10).minor_units;
        input.covers = vec![from_item(&hobbies, &clothes, d(4).minor_units)];
        let entries = look(&with_cover_months(input));
        let unused: Vec<_> = entries
            .iter()
            .filter_map(|entry| match entry {
                LookEntry::CoverNotNeeded { unused, .. } => Some(*unused),
                _ => None,
            })
            .collect();
        assert_eq!(unused, [d(1)], "{case}");
        assert!(overspends(entries).is_empty(), "{case}");
    }
}

/// Today's plan says what last month was over by too: 3 raised to 6 in November were enough for
/// October's 5, and 10 cut to 5 were not for October's 8, which November didn't spend.
#[test]
fn a_plan_changed_since_is_read_at_todays_amount() {
    let from_november = Some(super::month(TODAY));
    for (case, before, now, october, november, over) in [
        ("raised", 3, 6, 5, 4, Some(3)),
        ("cut", 10, 5, 8, 0, None),
        ("cut, and spent on", 10, 5, 8, 2, Some(2)),
    ] {
        let (clothes, mut input) = clothes(october, november, 1_000);
        let version = |amount, in_force| ItemInput {
            amount,
            in_force,
            ..clothes.clone()
        };
        let first = MonthSpan {
            from: None,
            until: from_november,
        };
        let since = MonthSpan {
            from: from_november,
            until: None,
        };
        input.items = vec![version(d(before), first), version(d(now), since)];
        let wanted = over.map(|over| [d(over), d(0)]);
        assert_eq!(listed(&input), wanted, "{case}");
    }
}

/// The 2 of October were covered in October, from the hobbies or the emergency fund: they come off
/// neither November's 4 nor what November still asks for.
#[test]
fn a_cover_of_last_month_stays_with_last_month() {
    let hobbies = flexible("Hobbies", d(10));
    for from in [
        CoverSource::Bucket(id(&hobbies)),
        CoverSource::EmergencyFund,
    ] {
        let (clothes, mut input) = clothes(5, 4, 1_000);
        input.items.push(hobbies.clone());
        let last_month = CoverInput {
            month: super::month(IN_OCTOBER),
            on: IN_OCTOBER,
            from,
            ..from_item(&hobbies, &clothes, d(2).minor_units)
        };
        input.covers = vec![last_month];
        assert_eq!(listed(&input), Some([d(4), d(0)]));
    }
}
