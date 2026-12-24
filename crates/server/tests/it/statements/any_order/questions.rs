//! What coffer owes the list of possible duplicates, worked out from what the person sees and not
//! as coffer does it: a line that lands is asked about with every purchase it resembles that its
//! file doesn't list, and a question leaves the list only when somebody answers it or one file
//! shows the two are apart.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::ids::TransactionId;
use coffer_store::TransactionRecord;

use super::bank::{Card, Listed, Purchases, Says, recorded, says, showing};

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
    let (made, amount, wording) = (new.0 == old.0, new.2 == old.2, new.3 == old.3);
    let apart = new.1.since(old.1).unwrap().get_days().abs();
    // Outside the file's days, it had no reason to list the old one.
    apart <= 4 && ((made && amount) || (inside && wording && (made || amount)))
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

/// Whether one file of `card` lists a line of each.
fn side_by_side(card: &Card, one: &TransactionRecord, other: &TransactionRecord) -> bool {
    let lines = |one: &TransactionRecord| -> Vec<(Says, usize)> {
        let records = one.sources.iter().map(|record| {
            let (_, number) = record.provider_txn_id.as_str().rsplit_once(':').unwrap();
            (recorded(&record.fields), number.parse().unwrap())
        });
        records.collect()
    };
    let (one, other) = (lines(one), lines(other));
    card.files.iter().any(|listed| {
        let lists = |lines: &[(Says, usize)]| {
            lines.iter().any(|(look, number)| {
                let lines = listed.iter().filter(|(_, says)| says == look);
                lines.count() >= *number
            })
        };
        lists(&one) && lists(&other)
    })
}

/// Checks that merging `gone` into `kept` answered no other question: each is still asked, of
/// `kept` if it was of `gone`, unless one file lists the two or a person told them `apart`.
pub(super) fn assert_others_stay(
    card: &Card,
    (before, after): (&Purchases, &Purchases),
    (kept, gone): (TransactionId, TransactionId),
    apart: &BTreeSet<Pair>,
) {
    let now = |one| if one == gone { kept } else { one };
    let asked = questions(after);
    for (one, other) in questions(before) {
        let (one, other) = (now(one), now(other));
        let stays = one == other
            || asked.contains(&pair(one, other))
            || apart.contains(&pair(one, other))
            || side_by_side(card, &after[&one], &after[&other]);
        assert!(stays, "a merge answers another question");
    }
}
