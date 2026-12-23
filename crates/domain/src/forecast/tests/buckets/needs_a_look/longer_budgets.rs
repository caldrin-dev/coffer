//! A budget that repeats less often than monthly is over for its whole period, and the list speaks
//! only of what this month's spending added to that (money redesign §10.6).

use jiff::civil::{Date, date};

use super::super::quarterly;
use super::properties::overspends;
use super::{TODAY, at, d, flexible, look, spend};
use super::{from_item, id};
use crate::forecast::tests::{paid_on, with_cover_months};
use crate::forecast::{CoverInput, ForecastInput, ItemInput};
use crate::ids::CategoryId;
use crate::money::Money;
use crate::plan::CoverSource;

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
