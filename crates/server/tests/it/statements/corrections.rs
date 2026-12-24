//! Which lines are offered as corrections of a purchase already there, and what becomes of the
//! others (§5): they are added, and a person merges or dismisses them on the list of possible
//! duplicates. Coffer never says itself which of two purchases a line corrects.

use coffer_domain::ids::{AccountId, StatementOperationId, TransactionId};
use coffer_domain::transactions::{Notes, TransactionFlag};
use coffer_server::sync::statements::{ChangedLines, Imported, Target};
use coffer_store::TransactionRecord;

use super::{COFFEE, STORE, World, counts, file, world};

mod as_before;

const CAFE: &str = "2026-11-29,2026-11-30,CAFE,,Bought,14.00,Ada";

fn costing(amount: &str) -> String {
    STORE.replace("12.00", amount)
}

fn note(one: &TransactionRecord) -> Option<&str> {
    one.notes.as_ref().map(Notes::as_str)
}

impl World {
    /// How many lines of `rows` are offered as replacements, then what importing them did.
    async fn land(
        &self,
        rows: &[&str],
        account: AccountId,
        choice: Option<ChangedLines>,
    ) -> (u32, Imported) {
        let (text, into) = (file(rows), Target::Account(account));
        let preview = self.preview(&text, Some(&into)).await.unwrap();
        let offered = preview.changed.map_or(0, |changed| changed.count);
        let operation = StatementOperationId::new();
        let done = self.try_import(operation, &text, choice, &into).await;
        (offered, done.unwrap())
    }

    async fn one(&self, id: TransactionId) -> TransactionRecord {
        self.server.store.get_transaction(id).await.unwrap()
    }

    /// The purchases of `account` that cost `minor_units`, in id order.
    async fn costing(&self, account: AccountId, minor_units: i64) -> Vec<TransactionRecord> {
        let mut found = self.purchases(account).await;
        found.retain(|one| one.amount_minor == -minor_units);
        found.sort_by_key(|one| one.id);
        found
    }
}

struct Case {
    name: &'static str,
    there: Vec<String>,
    file: Vec<String>,
    /// How many lines can replace a purchase, and how many are to be checked.
    expected: (u32, u32),
}

fn cases() -> Vec<Case> {
    let bea = |line: &str| line.replace("Ada", "Bea");
    let nobodys = |line: &str| line.replace("Ada", "");
    let case = |name, there: &[String], file: &[String], expected| Case {
        name,
        there: there.to_vec(),
        file: file.to_vec(),
        expected,
    };
    let (old, new, other) = (costing("12.00"), costing("14.40"), costing("13.20"));
    let one = std::slice::from_ref(&old);
    vec![
        case("one for one", one, std::slice::from_ref(&new), (1, 0)),
        case(
            "two lines for one",
            one,
            &[new.clone(), other.clone()],
            (0, 2),
        ),
        case(
            "two equal lines for one",
            one,
            &[new.clone(), new.clone()],
            (0, 2),
        ),
        case(
            "a line whose twin was there",
            &[old.clone(), new.clone()],
            &[new.clone(), new.clone()],
            (0, 1),
        ),
        case(
            "an unchanged twin",
            &[old.clone(), old.clone()],
            &[old.clone(), new.clone()],
            (0, 1),
        ),
        case(
            "two equal purchases",
            &[old.clone(), old.clone()],
            std::slice::from_ref(&new),
            (0, 1),
        ),
        case("the buyer alone", one, &[bea(&old)], (1, 0)),
        case(
            "a buyer named since",
            &[nobodys(&old)],
            std::slice::from_ref(&new),
            (1, 0),
        ),
        case("another buyer and amount", one, &[bea(&new)], (0, 1)),
        case(
            "another buyer's beside its own",
            one,
            &[new, bea(&other)],
            (1, 0),
        ),
    ]
}

#[tokio::test]
async fn only_a_line_that_can_be_no_other_purchases_is_offered() {
    for case in cases() {
        let world = world().await;
        let there: Vec<_> = case.there.iter().map(String::as_str).collect();
        let card = world.card(&there).await;
        let before = world.purchases(card).await;
        let lines: Vec<_> = case.file.iter().map(String::as_str).collect();
        let keep = Some(ChangedLines::KeepBoth);
        let (offered, done) = world.land(&lines, card, keep).await;
        let found = (offered, done.receipt.to_check);
        assert_eq!(found, case.expected, "{}", case.name);
        assert_eq!(done.receipt.replaced, 0, "{}", case.name);
        for old in before {
            assert!(world.one(old.id).await == old, "{}", case.name);
        }
    }
}

/// STORE at 14.00 could be the store's 12.00 or the café's 14.00, and STORE at 13.00 only the
/// store's: neither takes one.
#[tokio::test]
async fn a_line_that_fits_two_purchases_takes_neither() {
    let world = world().await;
    let card = world.card(&[STORE, CAFE]).await;
    let [store] = &world.costing(card, 1200).await[..] else {
        panic!("one purchase");
    };
    world.note(store.id, "for the kitchen").await;
    let rows = [&*costing("14.00"), &costing("13.00")];
    let replace = Some(ChangedLines::Replace);
    let (offered, done) = world.land(&rows, card, replace).await;
    assert_eq!((offered, counts(&done)), (0, [2, 0, 0, 0]));
    assert_eq!(done.receipt.to_check, 2);
    assert_eq!(world.spent(card).await, 1200 + 1400 + 1400 + 1300);
    let store = world.one(store.id).await;
    assert_eq!(
        (store.amount_minor, note(&store)),
        (-1200, Some("for the kitchen"))
    );
}

/// Of two equal purchases one is still listed, and nothing says which.
#[tokio::test]
async fn nothing_says_which_of_two_equal_purchases_changed() {
    let tipped = costing("14.40");
    for noted in [0, 1] {
        for rows in [vec![STORE, &*tipped], vec![&*tipped]] {
            let world = world().await;
            let card = world.card(&[STORE, STORE]).await;
            let ids: Vec<_> = world.costing(card, 1200).await;
            let ids: Vec<_> = ids.iter().map(|one| one.id).collect();
            world.note(ids[noted], "for the kitchen").await;
            // There is nothing to choose.
            let (offered, done) = world.land(&rows, card, None).await;
            assert_eq!((offered, done.receipt.new), (0, 1), "{noted}");
            assert_eq!(done.receipt.to_check, 1, "{noted}");

            // Merged with one it may be, it is one purchase of the new amount.
            let new = &world.costing(card, 1440).await[0];
            assert_eq!(new.flags, [TransactionFlag::PossibleDuplicate]);
            let may_be = new.duplicate_candidates[0];
            assert!(ids.contains(&may_be), "{noted}");
            let ledger = &world.server.ledger;
            let merged = ledger.merge(&world.alice, may_be, new.id, false).await;
            merged.unwrap();
            assert_eq!(world.one(may_be).await.amount_minor, -1440);
            assert_eq!(world.spent(card).await, 1200 + 1440, "{noted}");
            let kept = world.one(ids[noted]).await;
            assert_eq!(note(&kept), Some("for the kitchen"), "{noted}");
        }
    }
}

/// A person answers on the list of possible duplicates, though both are one card's.
#[tokio::test]
async fn the_list_of_possible_duplicates_settles_a_correction() {
    let world = world().await;
    let ledger = &world.server.ledger;
    let card = world.card(&[STORE]).await;
    let old = world.purchases(card).await[0].id;
    world.note(old, "for the kitchen").await;
    let (tipped, more) = (costing("14.40"), costing("13.20"));
    let rows = [&*tipped, &more];
    let (_, done) = world.land(&rows, card, None).await;
    assert_eq!(done.receipt.to_check, 2);
    let [new, other] = [1440, 1320].map(|cost| world.costing(card, cost));
    let (new, other) = (new.await[0].id, other.await[0].id);
    for one in [new, other] {
        assert_eq!(world.one(one).await.duplicate_candidates, [old]);
    }

    // The note is never lost by the way.
    let lost = ledger.merge(&world.alice, new, old, false).await;
    assert!(lost.is_err());
    let merged = ledger.merge(&world.alice, old, new, false).await;
    merged.unwrap();
    let kept = world.one(old).await;
    assert_eq!(
        (kept.amount_minor, note(&kept)),
        (-1440, Some("for the kitchen"))
    );
    // The file lists both lines, so the other one is another purchase: that is settled too.
    let other = world.one(other).await;
    assert!(other.duplicate_candidates.is_empty() && other.flags.is_empty());
    assert_eq!(world.spent(card).await, 1440 + 1320);

    // Neither file adds or asks anything again.
    let (offered, again) = world.land(&[STORE], card, None).await;
    assert!(offered == 0 && again.known);
    let (offered, again) = world.land(&[&tipped, &more, COFFEE], card, None).await;
    assert_eq!((offered, counts(&again)), (0, [1, 0, 2, 0]));
    assert_eq!(again.receipt.to_check, 0);

    // Parted again, each shows its own line.
    let records = world.one(old).await.sources;
    let record = records.iter().find(|one| one.fields.amount_minor == -1440);
    let parted = ledger.unmerge(&world.alice, old, record.unwrap().id, None);
    parted.await.unwrap();
    let kept = world.one(old).await;
    assert_eq!(
        (kept.amount_minor, note(&kept)),
        (-1200, Some("for the kitchen"))
    );
}

#[tokio::test]
async fn a_correction_dismissed_stays_a_purchase() {
    let world = world().await;
    let ledger = &world.server.ledger;
    let card = world.card(&[STORE, STORE]).await;
    let tipped = costing("14.40");
    world.land(&[&tipped], card, None).await;
    let new = world.costing(card, 1440).await.remove(0);
    let asked = &new.duplicate_candidates;
    assert_eq!(asked.len(), 2);
    let dismissed = ledger.dismiss_duplicate(&world.alice, new.id, asked).await;
    dismissed.unwrap();
    assert_eq!(world.one(new.id).await.flags, []);
    let (offered, again) = world.land(&[&tipped, COFFEE], card, None).await;
    assert_eq!((offered, again.receipt.to_check), (0, 0));
    assert_eq!(world.spent(card).await, 2400 + 1440 + 450);
}

/// Whichever of two statement purchases is kept, it shows the line that came last.
#[tokio::test]
async fn merging_shows_the_line_that_came_last() {
    for keep_new in [false, true] {
        let world = world().await;
        let card = world.card(&[STORE]).await;
        let old = world.purchases(card).await[0].id;
        let tipped = costing("14.40");
        let keep = Some(ChangedLines::KeepBoth);
        let (offered, done) = world.land(&[&tipped], card, keep).await;
        assert_eq!((offered, done.receipt.to_check), (1, 0));
        let new = world.costing(card, 1440).await[0].id;
        let (kept, gone) = if keep_new { (new, old) } else { (old, new) };
        let ledger = &world.server.ledger;
        let merged = ledger.merge(&world.alice, kept, gone, false).await;
        merged.unwrap();
        assert_eq!(world.one(kept).await.amount_minor, -1440);
    }
}
