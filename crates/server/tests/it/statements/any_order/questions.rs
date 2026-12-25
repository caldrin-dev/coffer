//! What coffer owes the list of possible duplicates, worked out from what the person sees and not
//! as coffer does it: a line that lands is asked about with every purchase it resembles that its
//! file doesn't list, and a question leaves the list only when somebody answers it or one file
//! shows the two are apart.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::TransactionId;
use coffer_store::TransactionRecord;

use super::bank::{Listed, Purchases, Says, says, showing};

/// The most purchases that one line is asked about with.
const MOST_ASKED: usize = 8;

/// Two purchases on the list, the lower id first.
pub(super) type Pair = (TransactionId, TransactionId);

pub(super) fn pair(one: TransactionId, other: TransactionId) -> Pair {
    (one.min(other), one.max(other))
}

/// All that the list asks about `all`.
pub(super) fn questions(all: &Purchases) -> BTreeSet<Pair> {
    let each = all.values().flat_map(|one| {
        let maybe = one.duplicate_candidates.iter();
        maybe.map(|other| pair(one.id, *other))
    });
    each.collect()
}

/// Whether a person would take `new` for a correction of `old`, which its file doesn't list.
fn resembles(new: &Says, old: &Says, listed: &Listed) -> bool {
    let days = || listed.iter().map(|(_, says)| says.1);
    let inside = days().min() <= Some(old.1) && Some(old.1) <= days().max();
    alike(new, old, inside)
}

/// Whether two purchases may be one. `inside` says whether a file that lists the one had a reason
/// to list the other: it covers the day that one cleared.
fn alike(one: &Says, other: &Says, inside: bool) -> bool {
    let (made, amount, wording) = (one.0 == other.0, one.2 == other.2, one.3 == other.3);
    let apart = one.1.since(other.1).unwrap().get_days().abs();
    apart <= 4 && ((made && amount) || (inside && wording && (made || amount)))
}

/// Of two purchases that stay, that only an undone file listed both and that nobody told apart:
/// whether they are asked about again. `one_in` and `other_in` are the files left that list each.
pub(super) fn asked_again(
    one: &Says,
    one_in: &[&Listed],
    other: &Says,
    other_in: &[&Listed],
) -> bool {
    let covers = |files: &[&Listed], day| {
        files.iter().any(|listed| {
            let days = || listed.iter().map(|(_, says)| says.1);
            days().any(|one| one <= day) && days().any(|one| one >= day)
        })
    };
    // Without a file left, both were lines of the undone one, and nothing counts one of them twice.
    let some_left = !one_in.is_empty() || !other_in.is_empty();
    let inside = covers(one_in, other.1) || covers(other_in, one.1);
    some_left && alike(one, other, inside)
}

/// Whether two purchases, of which one was just taken out of a merged one, may be one: as two that
/// stay, but without a file left nothing says that one had no reason to list the other.
pub(super) fn may_still_be_one(
    one: &Says,
    one_in: &[&Listed],
    other: &Says,
    other_in: &[&Listed],
) -> bool {
    let none_left = one_in.is_empty() && other_in.is_empty();
    asked_again(one, one_in, other, other_in) || (none_left && alike(one, other, true))
}

/// Whether `one` is in as many questions as an un-merge brings it to.
pub(super) fn has_the_most(asks: &BTreeSet<Pair>, one: TransactionId) -> bool {
    let its = asks.iter().filter(|two| two.0 == one || two.1 == one);
    its.count() >= MOST_ASKED
}

/// Checks that of the pairs `owed` an undo asks about each, or for a purchase with too many
/// earlier ones about the most, and that it asks about no others.
pub(super) fn assert_asked_again(asked: &BTreeSet<Pair>, owed: &BTreeSet<Pair>) {
    assert!(asked.is_subset(owed), "an undo asks about two for nothing");
    let by_later = |pairs: &BTreeSet<Pair>| {
        let mut many: BTreeMap<TransactionId, usize> = BTreeMap::new();
        for (_, later) in pairs {
            *many.entry(*later).or_default() += 1;
        }
        many
    };
    let mut owed = by_later(owed);
    for many in owed.values_mut() {
        *many = MOST_ASKED.min(*many);
    }
    assert!(by_later(asked) == owed, "an undo doesn't ask about two");
}

/// Checks that `landed`, a line of `listed` that wasn't there, is asked about with each of
/// `before` that it resembles and the file doesn't list. Of equal ones, it says how many.
pub(super) fn assert_asked(landed: &TransactionRecord, listed: &Listed, before: &Purchases) {
    let new = says(landed);
    let looks: BTreeSet<Says> = before.values().map(says).collect();
    let mut owed: BTreeMap<Says, usize> = BTreeMap::new();
    for old in looks {
        let lines = listed.iter().filter(|(_, says)| *says == old).count();
        let left = showing(before, &old).saturating_sub(lines);
        if left > 0 && resembles(&new, &old, listed) {
            owed.insert(old, left);
        }
    }
    let mut asked: BTreeMap<Says, usize> = BTreeMap::new();
    let maybe = landed.duplicate_candidates.iter();
    for old in maybe.filter_map(|other| before.get(other)) {
        *asked.entry(says(old)).or_default() += 1;
    }
    if owed.values().sum::<usize>() <= MOST_ASKED {
        assert!(asked == owed, "a line isn't asked about as it should be");
    } else {
        let many = asked.values().sum::<usize>();
        assert_eq!(many, MOST_ASKED, "a line isn't asked about with the most");
        let within = asked.iter().all(|(old, many)| owed.get(old) >= Some(many));
        assert!(within, "a line is asked about with another");
    }
}
