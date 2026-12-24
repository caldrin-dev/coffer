//! What a person said are two purchases stays said while the records it was about are held,
//! wherever a merge took them, and when the bank lists one of them under a new id meanwhile.

use coffer_domain::ids::TransactionId;
use coffer_domain::transactions::{TransactionFlag, TransactionOrigin};
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::TransactionRecord;

use super::super::exactly_once::{flagged, holding, note, notes, records, replacing};
use super::super::{account, bound_link, enter, record, world};
use super::{Fed, fed};

/// Two providers bound to an account where a person had entered a purchase.
async fn fed_after_entering(day: i8, amount_minor: i64) -> (Fed, TransactionId) {
    let world = world().await;
    let wrong = account(&world).await;
    let right = account(&world).await;
    let entered = enter(&world, &wrong, day, amount_minor).await;
    let links = vec![
        bound_link(&world, &wrong).await,
        bound_link(&world, &wrong).await,
    ];
    let fed = Fed {
        world,
        wrong,
        right,
        links,
    };
    (fed, entered)
}

impl Fed {
    /// Answers the question `id` asks: it is none of those it lists.
    async fn dismiss(&self, id: TransactionId) {
        let all = self.all().await;
        let asking = all.iter().find(|one| one.id == id).unwrap();
        let listed = &asking.duplicate_candidates;
        assert!(!listed.is_empty(), "it asks nothing");
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        let done = ledger.dismiss_duplicate(alice, id, listed).await;
        done.unwrap();
    }

    async fn merge(&self, kept: TransactionId, gone: TransactionId) {
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        ledger.merge(alice, kept, gone, false).await.unwrap();
    }
}

/// Whether a person is asked if the two are one purchase.
fn asked(all: &[TransactionRecord], one: TransactionId, other: TransactionId) -> bool {
    all.iter().any(|row| {
        (row.id == one && row.duplicate_candidates.contains(&other))
            || (row.id == other && row.duplicate_candidates.contains(&one))
    })
}

fn lunch(id: &str, day: i8, words: &str) -> NormalizedTransaction {
    record(id, day, -290, words, false)
}

fn hold() -> NormalizedTransaction {
    record("hold", 1, -4_210, "HARBOR TABLE", true)
}

/// A posted record that names the hold, in other words than it.
fn bill(id: &str) -> NormalizedTransaction {
    replacing(record(id, 3, -4_210, "CITY MARKET", false), "hold")
}

/// The hold and the bill that names it, which a person said are two purchases.
async fn told_from_its_bill() -> Fed {
    let fed = fed().await;
    fed.tell(0, vec![hold()], &[]).await;
    fed.tell(0, vec![hold(), bill("bill")], &[]).await;
    fed.unmerge("bill").await;
    assert_eq!(fed.all().await.len(), 2, "not un-merged");
    fed
}

/// The records of each transaction, sorted.
fn held_by(all: &[TransactionRecord]) -> Vec<Vec<&str>> {
    let mut held: Vec<_> = all.iter().map(records).collect();
    held.sort_unstable();
    held
}

/// The purchase told apart from the one entered is merged into a hold afterwards: the answer
/// is about the hold's transaction from then on, unbound or not.
#[tokio::test]
async fn an_answer_goes_where_a_merge_took_its_record() {
    let (mut fed, entered) = fed_after_entering(5, -290).await;
    let wrong = fed.wrong.clone();
    let smaller = record("hold", 5, -250, "HARBOR TABLE", true);
    let listed = vec![smaller, lunch("a", 6, "CITY MARKET")];
    fed.tell(0, listed, &[]).await;
    let (own, into) = (fed.id_of("a").await, fed.id_of("hold").await);
    assert!(asked(&fed.all().await, own, entered), "nothing to answer");
    fed.dismiss(own).await;
    fed.merge(into, own).await;
    assert!(!fed.all().await.iter().any(flagged), "asked by the merge");

    fed.unbind(0).await;
    assert!(!fed.all().await.iter().any(flagged), "asked by the unbind");
    fed.bind(0, &wrong).await;

    assert!(!fed.all().await.iter().any(flagged), "asked by the bind");
    assert!(fed.told_apart(entered).await == [into], "forgotten");
}

/// The purchase told apart held two providers' records, which a person then un-merged: what
/// was said of the two together is said of neither, held or not.
#[tokio::test]
async fn an_answer_about_two_records_since_parted_waits_for_neither() {
    for unbound in [false, true] {
        let case = format!("unbound: {unbound}");
        let (mut fed, entered) = fed_after_entering(5, -290).await;
        fed.tell(0, vec![lunch("a", 6, "CITY MARKET")], &[]).await;
        fed.tell(1, vec![lunch("b", 5, "CITY MARKET")], &[]).await;
        let both = fed.id_of("a").await;
        assert!(fed.id_of("b").await == both, "{case}: not one");
        fed.dismiss(both).await;
        fed.unmerge("b").await;
        let near = fed.id_of("b").await;
        assert!(
            asked(&fed.all().await, near, entered),
            "{case}: the nearest"
        );
        if unbound {
            fed.unbind(0).await;
            fed.unbind(1).await;
        }

        let asking = near.max(entered);
        fed.dismiss(asking).await;

        let all = fed.all().await;
        assert!(!asked(&all, near, entered), "{case}: asked again");
        assert!(asked(&all, both, entered), "{case}: nobody is asked");
    }
}

/// The purchase entered by hand holds a bank's record and was told apart from another bank's,
/// which is held when the first is unbound. It is the person's again, and still another
/// purchase than that one, even once the bank takes its record back.
#[tokio::test]
async fn an_answer_that_waits_stays_with_the_purchase_returned_to_the_person() {
    let (mut fed, entered) = fed_after_entering(5, -290).await;
    let wrong = fed.wrong.clone();
    fed.tell(0, vec![lunch("a", 5, "CITY MARKET")], &[]).await;
    fed.merge(entered, fed.id_of("a").await).await;
    fed.tell(1, vec![lunch("x", 6, "CITY MARKET")], &[]).await;
    fed.unmerge("x").await;
    let other = fed.id_of("x").await;
    assert!(!fed.all().await.iter().any(flagged), "answered");

    fed.unbind(1).await;
    fed.unbind(0).await;
    let all = fed.all().await;
    let own = all.iter().find(|one| one.id == entered).unwrap();
    assert_eq!(own.origin, TransactionOrigin::Manual, "not returned");
    fed.tell(0, Vec::new(), &["a"]).await;

    assert!(!fed.all().await.iter().any(flagged), "asked again");
    fed.bind(1, &wrong).await;
    assert!(!fed.all().await.iter().any(flagged), "asked by the bind");
    assert!(fed.told_apart(entered).await == [other], "forgotten");
}

/// The purchase told apart from the one entered by hand moves to another account while the
/// record it was told by is held. An answer is about one account, so it stays behind, and the
/// bank of the one entered can still be unbound.
#[tokio::test]
async fn an_answer_about_a_purchase_that_moved_away_stops_no_unbind() {
    let (mut fed, entered) = fed_after_entering(5, -290).await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    fed.links.push(bound_link(&fed.world, &wrong).await);
    fed.tell(2, vec![lunch("a", 5, "CITY MARKET")], &[]).await;
    fed.merge(entered, fed.id_of("a").await).await;
    fed.tell(0, vec![lunch("x", 6, "CITY MARKET")], &[]).await;
    fed.unmerge("x").await;
    let other = fed.id_of("x").await;
    fed.tell(1, vec![lunch("y", 6, "CITY MARKET")], &[]).await;
    assert!(fed.id_of("y").await == other, "not with the one told apart");

    fed.unbind(0).await;
    fed.unbind(1).await;
    fed.bind(1, &right).await;
    let moved = fed.of(&right).await;
    assert!(moved.iter().any(|one| one.id == other), "it didn't move");
    fed.unbind(1).await;

    fed.unbind(2).await;

    let here = fed.of(&wrong).await;
    let own = here.iter().find(|one| one.id == entered).unwrap();
    assert_eq!(own.origin, TransactionOrigin::Manual, "not returned");
    assert!(fed.told_apart(entered).await.is_empty(), "across accounts");
}

/// While unbound: a bank takes the bill back and lists it under a new id, which names the hold
/// again.
#[tokio::test]
async fn a_bill_under_a_new_id_while_unbound_is_still_told_apart() {
    for elsewhere in [false, true] {
        for noted in [&[][..], &["hold"], &["bill"], &["hold", "bill"]] {
            let case = format!("elsewhere {elsewhere}, noted {noted:?}");
            let mut fed = told_from_its_bill().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
            for id in noted {
                note(&fed.world, fed.id_of(id).await, id).await;
            }
            fed.unbind(0).await;

            fed.tell(0, vec![hold(), bill("again")], &["bill"]).await;
            fed.bind(0, &to).await;

            let all = fed.all().await;
            assert_eq!(held_by(&all), [["again"], ["hold"]], "{case}: undone");
            for (id, now) in [("hold", "hold"), ("bill", "again")] {
                let written = noted.contains(&id).then_some(id);
                assert_eq!(notes(holding(&all, now)), written, "{case}: crossed");
            }
            assert!(!all.iter().any(flagged), "{case}: asked again");
            let removed = TransactionFlag::SourceRemoved;
            let gone = all.iter().any(|one| one.flags.contains(&removed));
            assert!(!gone, "{case}: said to be withdrawn");
            let own = holding(&all, "hold").id;
            let other = holding(&all, "again").id;
            assert!(fed.told_apart(own).await == [other], "{case}: forgotten");
        }
    }
}

/// Two records are listed for the bill taken back, both naming the hold: neither is the hold's.
#[tokio::test]
async fn two_bills_for_the_one_told_apart_both_stay_apart_from_the_hold() {
    for unbound in [false, true] {
        let case = format!("unbound: {unbound}");
        let mut fed = told_from_its_bill().await;
        let wrong = fed.wrong.clone();
        if unbound {
            fed.unbind(0).await;
        }
        let listed = vec![hold(), bill("one"), bill("two")];
        fed.tell(0, listed, &["bill"]).await;
        if !unbound {
            fed.unbind(0).await;
        }

        fed.bind(0, &wrong).await;

        let all = fed.all().await;
        assert_eq!(held_by(&all), [["hold"], ["one"], ["two"]], "{case}");
    }
}

/// A merge a person made after saying they are two is the last word: the new bill joins the
/// hold it names. Un-merged again, they are two again.
#[tokio::test]
async fn a_merge_after_the_answer_wins_until_it_is_undone() {
    for undone in [false, true] {
        for unbound in [false, true] {
            let case = format!("undone {undone}, unbound {unbound}");
            let mut fed = told_from_its_bill().await;
            let wrong = fed.wrong.clone();
            fed.merge(fed.id_of("hold").await, fed.id_of("bill").await)
                .await;
            if undone {
                fed.unmerge("bill").await;
            }
            if unbound {
                fed.unbind(0).await;
            }
            fed.tell(0, vec![hold(), bill("again")], &["bill"]).await;
            if !unbound {
                fed.unbind(0).await;
            }

            fed.bind(0, &wrong).await;

            let all = fed.all().await;
            if undone {
                assert_eq!(held_by(&all), [["again"], ["hold"]], "{case}");
            } else {
                assert_eq!(held_by(&all), [["again", "hold"]], "{case}");
            }
            assert!(!all.iter().any(flagged), "{case}: asked");
        }
    }
}

/// The bill was told apart from another provider's purchase as well, and nobody said anything
/// about a third: the new id keeps the one answer and doesn't make up the other.
#[tokio::test]
async fn a_new_id_keeps_each_answer_and_makes_up_none() {
    for unbound in [false, true] {
        let case = format!("unbound: {unbound}");
        let mut fed = told_from_its_bill().await;
        let wrong = fed.wrong.clone();
        let other = |id, words| record(id, 4, -4_210, words, false);
        fed.tell(1, vec![other("z", "CITY MARKET")], &[]).await;
        assert_eq!(records(holding(&fed.all().await, "bill")), ["bill", "z"]);
        fed.unmerge("z").await;
        if unbound {
            fed.unbind(0).await;
        }
        fed.tell(0, vec![hold(), bill("again")], &["bill"]).await;
        if !unbound {
            fed.unbind(0).await;
        }

        fed.bind(0, &wrong).await;

        let all = fed.all().await;
        assert_eq!(held_by(&all), [["again"], ["hold"], ["z"]], "{case}");
        let [again, hold, z] = ["again", "hold", "z"].map(|id| holding(&all, id).id);
        let mut told = vec![hold, z];
        told.sort_unstable();
        assert!(fed.told_apart(again).await == told, "{case}: forgotten");
        assert!(!asked(&all, again, z), "{case}: asked again");
        assert!(fed.told_apart(hold).await == [again], "{case}: made up");
    }
}

/// Both the hold and its bill go, and a bill under a new id names the hold that is gone: no
/// answer is left to keep, and it is one purchase.
#[tokio::test]
async fn an_answer_whose_records_both_went_says_nothing_of_the_next() {
    for unbound in [false, true] {
        let case = format!("unbound: {unbound}");
        let mut fed = told_from_its_bill().await;
        let wrong = fed.wrong.clone();
        if unbound {
            fed.unbind(0).await;
        }
        fed.tell(0, Vec::new(), &["bill", "hold"]).await;
        fed.tell(0, vec![bill("again")], &[]).await;
        if !unbound {
            fed.unbind(0).await;
        }

        fed.bind(0, &wrong).await;

        let all = fed.all().await;
        let own = holding(&all, "again").id;
        assert!(fed.told_apart(own).await.is_empty(), "{case}: made up");
    }
}
