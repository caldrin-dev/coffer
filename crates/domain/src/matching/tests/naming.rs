//! What a provider's name for an earlier record can't join (M2).

use super::super::{Candidate, Incoming, Placement, Replaced, place};
use super::{hold, join, new, posted};

#[test]
fn a_name_joins_nothing_a_person_told_apart() {
    let earlier = hold(4, -90, "CITY FUEL");
    let names = |id: &str, replaces, apart: &[&Candidate]| Incoming {
        replaces: Some(replaces),
        apart: apart.iter().map(|one| one.transaction).collect(),
        ..posted(id, 7, -4_000, "HARBOR TABLE")
    };
    let to_earlier = || Replaced::Transaction(earlier.transaction);
    let to_held = || Replaced::Record("held".into());
    let around = std::slice::from_ref(&earlier);
    let told = names("posted", to_earlier(), &[&earlier]);
    assert_eq!(place(&[told], around), [new()], "by its own name");
    let held = names("held", to_earlier(), &[]);
    let told = names("posted", to_held(), &[&earlier]);
    assert_eq!(
        place(&[held, told], around),
        [join(&earlier), new()],
        "by the name of the one it names"
    );
    let held = names("held", to_earlier(), &[&earlier]);
    let bill = names("posted", to_held(), &[]);
    assert_eq!(
        place(&[held, bill], around),
        [Placement::With(1), new()],
        "along with the one it names"
    );
}
