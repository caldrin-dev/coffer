//! A line that isn't there yet always lands as a purchase, whatever it resembles (§5). If it may
//! be a correction of one that the file doesn't list, the two go on the list of possible
//! duplicates, where a person merges or dismisses them.

use coffer_domain::ids::{AccountId, SourceRecordId, TransactionId};
use coffer_domain::transactions::{Notes, TransactionFlag};
use coffer_server::sync::statements::{Imported, Target};
use coffer_store::TransactionRecord;
use jiff::SignedDuration;

use super::{COFFEE, STORE, World, file, world};

mod as_before;

fn costing(amount: &str) -> String {
    STORE.replace("12.00", amount)
}

fn note(one: &TransactionRecord) -> Option<&str> {
    one.notes.as_ref().map(Notes::as_str)
}

impl World {
    pub(super) async fn land(&self, rows: &[&str], account: AccountId) -> Imported {
        self.import(&file(rows), &Target::Account(account)).await
    }

    pub(super) async fn one(&self, id: TransactionId) -> TransactionRecord {
        self.server.store.get_transaction(id).await.unwrap()
    }

    /// The purchases of `account` that cost `minor_units`, in id order.
    pub(super) async fn costing(
        &self,
        account: AccountId,
        minor_units: i64,
    ) -> Vec<TransactionRecord> {
        let mut found = self.purchases(account).await;
        found.retain(|one| one.amount_minor == -minor_units);
        found.sort_by_key(|one| one.id);
        found
    }

    pub(super) async fn merge(&self, kept: TransactionId, gone: TransactionId) {
        let ledger = &self.server.ledger;
        let merged = ledger.merge(&self.alice, kept, gone, false).await;
        assert_eq!(merged.unwrap().id, kept);
    }

    /// Takes `record` out of `purchase`.
    pub(super) async fn part(&self, purchase: TransactionId, record: SourceRecordId) {
        let ledger = &self.server.ledger;
        let parted = ledger.unmerge(&self.alice, purchase, record, None).await;
        parted.unwrap();
    }
}

struct Case {
    name: &'static str,
    there: &'static [&'static str],
    file: &'static [&'static str],
    /// How many of its lines are added, and how many are to be checked.
    expected: (u32, u32),
    spent: i64,
}

const OLD: &str = "2026-11-29,2026-11-30,CAFE,,Bought,45.00,Ada";
const TIPPED: &str = "2026-11-29,2026-11-30,CAFE,,Bought,54.00,Ada";
const FARE: &str = "2026-11-29,2026-11-30,FARE,,Bought,1.00,";
const ADAS_FARE: &str = "2026-11-29,2026-11-30,FARE,,Bought,1.00,Ada";

const CASES: [Case; 15] = [
    Case {
        name: "with the tip",
        there: &[OLD],
        file: &[TIPPED],
        expected: (1, 1),
        spent: 9_900,
    },
    Case {
        name: "beside the one it resembles",
        there: &[OLD],
        file: &[OLD, TIPPED],
        expected: (1, 0),
        spent: 9_900,
    },
    Case {
        name: "another wording, a day later, in the next file",
        there: &["2026-11-29,2026-11-30,ACME ONLINE,,Bought,1250.00,Ada"],
        file: &["2026-11-29,2026-12-01,ACME STORE,,Bought,1250.00,Ada"],
        expected: (1, 1),
        spent: 250_000,
    },
    Case {
        name: "a coffee a day, each in its month's file",
        there: &["2026-11-30,2026-11-30,COFFEE,,Bought,4.50,Ada"],
        file: &["2026-12-01,2026-12-01,COFFEE,,Bought,4.50,Ada"],
        expected: (1, 0),
        spent: 900,
    },
    Case {
        name: "another wording and amount",
        there: &[OLD],
        file: &["2026-11-29,2026-11-30,CAFE BAR,,Bought,54.00,Ada"],
        expected: (1, 0),
        spent: 9_900,
    },
    Case {
        name: "a purchase and its refund",
        there: &[OLD],
        file: &["2026-11-29,2026-11-30,CAFE,,Returned,-45.00,Ada"],
        expected: (1, 0),
        spent: 0,
    },
    Case {
        name: "4 days apart",
        there: &["2026-11-25,2026-11-26,CAFE,,Bought,45.00,Ada"],
        file: &["2026-11-25,2026-11-30,CAFE,,Bought,45.00,Ada"],
        expected: (1, 1),
        spent: 9_000,
    },
    Case {
        name: "5 days apart",
        there: &["2026-11-24,2026-11-25,CAFE,,Bought,45.00,Ada"],
        file: &["2026-11-24,2026-11-30,CAFE,,Bought,45.00,Ada"],
        expected: (1, 0),
        spent: 9_000,
    },
    Case {
        name: "the buyer alone",
        there: &[OLD],
        file: &["2026-11-29,2026-11-30,CAFE,,Bought,45.00,Bea"],
        expected: (1, 1),
        spent: 9_000,
    },
    Case {
        name: "another buyer and amount",
        there: &[OLD],
        file: &["2026-11-29,2026-11-30,CAFE,,Bought,54.00,Bea"],
        expected: (1, 1),
        spent: 9_900,
    },
    Case {
        name: "two equal lines for one",
        there: &[OLD],
        file: &[TIPPED, TIPPED],
        expected: (2, 2),
        spent: 15_300,
    },
    Case {
        name: "a line whose twin was there",
        there: &[OLD, TIPPED],
        file: &[TIPPED, TIPPED],
        expected: (1, 1),
        spent: 15_300,
    },
    Case {
        name: "an unchanged twin",
        there: &[OLD, OLD],
        file: &[OLD, TIPPED],
        expected: (1, 1),
        spent: 14_400,
    },
    Case {
        name: "a line that resembles two",
        there: &[OLD, "2026-11-29,2026-11-30,BAR,,Bought,54.00,Ada"],
        file: &[TIPPED],
        expected: (1, 1),
        spent: 15_300,
    },
    Case {
        name: "a buyer on each of three, and one more",
        there: &[FARE, FARE, FARE],
        file: &[ADAS_FARE, ADAS_FARE, ADAS_FARE, ADAS_FARE],
        expected: (4, 4),
        spent: 700,
    },
];

#[tokio::test]
async fn a_line_lands_beside_what_it_resembles() {
    for case in &CASES {
        let world = world().await;
        let card = world.card(case.there).await;
        let before = world.purchases(card).await;
        let preview = world.preview(&file(case.file), None).await.unwrap();
        let told = (preview.to_add, preview.to_check);
        assert_eq!(told, case.expected, "{}", case.name);
        let done = world.land(case.file, card).await.receipt;
        assert_eq!((done.new, done.to_check), case.expected, "{}", case.name);
        assert_eq!(world.spent(card).await, case.spent, "{}", case.name);
        for old in before {
            assert!(world.one(old.id).await == old, "{}", case.name);
        }

        // Neither file adds anything again.
        for rows in [case.there, case.file] {
            let more: Vec<_> = rows.iter().copied().chain([COFFEE]).collect();
            let again = world.preview(&file(&more), None).await.unwrap();
            assert_eq!(again.to_add, 1, "{}", case.name);
            assert!(world.land(rows, card).await.known, "{}", case.name);
        }
        assert_eq!(world.spent(card).await, case.spent, "{}", case.name);
    }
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
            let done = world.land(&rows, card).await.receipt;
            assert_eq!((done.new, done.to_check), (1, 1), "{noted}");

            // Merged with one it may be, it is one purchase of the new amount.
            let new = &world.costing(card, 1440).await[0];
            assert_eq!(new.flags, [TransactionFlag::PossibleDuplicate]);
            let may_be = new.duplicate_candidates[0];
            assert!(ids.contains(&may_be), "{noted}");
            world.merge(may_be, new.id).await;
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
    let done = world.land(&[&tipped, &more], card).await;
    assert_eq!(done.receipt.to_check, 2);
    let [new, other] = [1440, 1320].map(|cost| world.costing(card, cost));
    let (new, other) = (new.await[0].id, other.await[0].id);
    for one in [new, other] {
        assert_eq!(world.one(one).await.duplicate_candidates, [old]);
    }

    // The note is never lost by the way.
    let lost = ledger.merge(&world.alice, new, old, false).await;
    assert!(lost.is_err());
    world.merge(old, new).await;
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
    assert!(world.land(&[STORE], card).await.known);
    let again = world.land(&[&tipped, &more, COFFEE], card).await.receipt;
    assert_eq!((again.new, again.already_there, again.to_check), (1, 2, 0));

    // Parted again, each shows its own line.
    let records = world.one(old).await.sources;
    let record = records.iter().find(|one| one.fields.amount_minor == -1440);
    world.part(old, record.unwrap().id).await;
    let kept = world.one(old).await;
    assert_eq!(
        (kept.amount_minor, note(&kept)),
        (-1200, Some("for the kitchen"))
    );
}

/// Two fares of 1.00 with one wording. The next file lists the one as it was and the other as
/// `FERRY`, and the last file corrects both. Either line may be either purchase, so coffer asks
/// about each with both, and goes on asking about the second once a person answers for the first,
/// even with the wrong one.
#[tokio::test]
async fn a_wrong_answer_leaves_the_other_questions() {
    let world = world().await;
    let ferry = FARE.replace("FARE", "FERRY");
    let card = world.card(&[FARE]).await;
    let done = world.land(&[FARE, &ferry], card).await;
    assert_eq!(done.receipt.to_check, 0, "the file lists what it resembles");
    let old: Vec<_> = world.costing(card, 100).await;
    let old: Vec<_> = old.iter().map(|one| one.id).collect();

    world.server.clock.advance(SignedDuration::from_mins(1));
    let (tram, bus) = (FARE.replace("FARE", "TRAM"), FARE.replace("FARE", "BUS"));
    let done = world.land(&[&tram, &bus], card).await;
    assert_eq!(done.receipt.to_check, 2);
    let all = world.costing(card, 100).await;
    let new: Vec<_> = all.iter().filter(|one| !old.contains(&one.id)).collect();
    assert_eq!(new.len(), 2);
    for one in &new {
        let mut asked = one.duplicate_candidates.clone();
        asked.sort_unstable();
        assert_eq!(asked, old, "each with both");
    }

    world.merge(old[0], new[0].id).await;
    let left = world.one(new[1].id).await.duplicate_candidates;
    assert_eq!(left, [old[1]], "one file lists the other two");
}

#[tokio::test]
async fn a_correction_dismissed_stays_a_purchase() {
    let world = world().await;
    let ledger = &world.server.ledger;
    let card = world.card(&[STORE, STORE]).await;
    let tipped = costing("14.40");
    world.land(&[&tipped], card).await;
    let new = world.costing(card, 1440).await.remove(0);
    let asked = &new.duplicate_candidates;
    assert_eq!(asked.len(), 2);
    let dismissed = ledger.dismiss_duplicate(&world.alice, new.id, asked).await;
    dismissed.unwrap();
    assert_eq!(world.one(new.id).await.flags, []);
    let again = world.land(&[&tipped, COFFEE], card).await;
    assert_eq!(again.receipt.to_check, 0);
    assert_eq!(world.spent(card).await, 2400 + 1440 + 450);
}

/// Whichever of two statement purchases is kept, it shows the line that came last, though that
/// one cleared first and whatever the clock says. The same once a third is taken out again.
#[tokio::test]
async fn merging_shows_the_line_that_came_last() {
    let corrected = "2026-11-29,2026-11-29,ACME STORE,Acme,Bought,12.00,Bea";
    let last = "2026-11-29,2026-11-28,ACME STORE,Acme,Bought,12.00,Cleo";
    for minutes in [1, 0, -1] {
        for keep_new in [false, true] {
            let case = format!("{minutes} minutes later, keep the new one: {keep_new}");
            let world = world().await;
            let card = world.card(&[STORE]).await;
            let old = world.purchases(card).await[0].id;
            let mut kept = old;
            for (line, name) in [(corrected, "Bea"), (last, "Cleo")] {
                let clock = &world.server.clock;
                clock.advance(SignedDuration::from_mins(minutes));
                world.land(&[line], card).await;
                let both = world.purchases(card).await;
                let new = both.iter().find(|one| one.id != kept).unwrap().id;
                let (stays, gone) = if keep_new { (new, kept) } else { (kept, new) };
                world.merge(stays, gone).await;
                kept = stays;
                let buyer = world.one(kept).await.buyer.unwrap();
                assert_eq!(buyer.as_str(), name, "{case}");
            }

            let records = world.one(kept).await.sources;
            let newest = records.iter().find(|one| {
                let buyer = one.fields.buyer.as_ref();
                buyer.is_some_and(|buyer| buyer.as_str() == "Cleo")
            });
            world.part(kept, newest.unwrap().id).await;
            let buyer = world.one(kept).await.buyer.unwrap();
            assert_eq!(buyer.as_str(), "Bea", "{case}");
        }
    }
}

/// The card that is proposed is the one of the last import, whatever the clock says.
#[tokio::test]
async fn the_card_of_the_last_import_is_proposed() {
    let world = world().await;
    world.card(&[STORE]).await;
    world.server.clock.advance(SignedDuration::from_mins(-1));
    let last = world.card(&[FARE]).await;
    let preview = world.preview(&file(&[COFFEE]), None).await.unwrap();
    assert_eq!(preview.account, Some(last));
}
