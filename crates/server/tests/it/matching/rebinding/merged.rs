//! Two providers' records a person said are one purchase, though nothing in them says so: they
//! are one again whenever both are in one account, whatever detour either took.

use super::*;

/// Both report the purchase in `wrong`, and a person merges the two.
async fn merged() -> Fed {
    let fed = fed().await;
    fed.tell(0, vec![wordless("a", -700)], &[]).await;
    fed.tell(1, vec![record("b", 20, -701, "78", false)], &[])
        .await;
    let (own, other) = (fed.id_of("a").await, fed.id_of("b").await);
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    ledger.merge(alice, own, other, false).await.unwrap();
    fed
}

/// Asserts that `account` has the purchase once, with both records.
async fn assert_once(fed: &Fed, account: &AccountRecord, case: &str) {
    let all = fed.of(account).await;
    assert_eq!(all.len(), 1, "{case}: the merge is undone");
    assert_eq!(records(&all[0]), ["a", "b"], "{case}");
    assert!(!flagged(&all[0]), "{case}: asked about itself");
}

#[tokio::test]
async fn a_merge_survives_one_provider_going_elsewhere_and_back() {
    for provider in [0, 1] {
        for noted in [false, true] {
            let case = format!("provider {provider}, noted {noted}");
            let mut fed = merged().await;
            let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
            if noted {
                note(&fed.world, fed.id_of("a").await, "mine").await;
            }
            let before = fed.of(&wrong).await;

            fed.unbind(provider).await;
            fed.bind(provider, &right).await;
            assert_eq!(fed.all().await.len(), 2, "{case}: one in each");
            fed.unbind(provider).await;
            fed.bind(provider, &wrong).await;

            assert_once(&fed, &wrong, &case).await;
            let after = fed.of(&wrong).await;
            assert!(after[0].id == before[0].id, "{case}: another transaction");
            assert_eq!(after[0].amount_minor, before[0].amount_minor, "{case}");
            assert_eq!(notes(&after[0]).is_some(), noted, "{case}: the note");
        }
    }
}

/// Each provider account is corrected in turn, so the two are apart for a while.
#[tokio::test]
async fn a_merge_follows_two_providers_corrected_one_after_the_other() {
    for first in [0, 1] {
        for noted in [false, true] {
            let case = format!("first {first}, noted {noted}");
            let mut fed = merged().await;
            let right = fed.right.clone();
            if noted {
                note(&fed.world, fed.id_of("a").await, "mine").await;
            }

            for provider in [first, 1 - first] {
                fed.unbind(provider).await;
                fed.bind(provider, &right).await;
            }

            assert!(fed.of(&fed.wrong).await.is_empty(), "{case}: left behind");
            assert_once(&fed, &right, &case).await;
            let after = fed.of(&right).await;
            assert_eq!(notes(&after[0]).is_some(), noted, "{case}: the note");
        }
    }
}

/// What a person wrote on the one that went elsewhere comes back with it.
#[tokio::test]
async fn a_note_written_on_the_detour_comes_back_to_the_merge() {
    for noted in [false, true] {
        let mut fed = merged().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        fed.unbind(0).await;
        fed.bind(0, &right).await;
        note(&fed.world, fed.id_of("a").await, "there").await;
        if noted {
            note(&fed.world, fed.id_of("b").await, "here").await;
        }

        fed.unbind(0).await;
        fed.bind(0, &wrong).await;

        if noted {
            let all = fed.of(&wrong).await;
            assert_eq!(all.len(), 2, "a note is lost");
            assert!(all.iter().any(flagged), "nobody is asked");
        } else {
            assert_once(&fed, &wrong, "noted there only").await;
            assert_eq!(notes(&fed.of(&wrong).await[0]), Some("there"));
        }
    }
}

/// The hold posts while it is elsewhere: what was said of it is said of its posted form,
/// whether that names it or only looks like it.
#[tokio::test]
async fn a_merge_survives_the_hold_posting_on_the_detour() {
    for named in [true, false] {
        let case = format!("named {named}");
        let mut fed = fed().await;
        let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
        let hold = record("hold", 5, -700, "COFFEE CORNER", true);
        fed.tell(0, vec![hold], &[]).await;
        fed.tell(1, vec![record("b", 20, -701, "78", false)], &[])
            .await;
        let (own, other) = (fed.id_of("hold").await, fed.id_of("b").await);
        let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
        ledger.merge(alice, own, other, false).await.unwrap();
        fed.unbind(0).await;
        fed.bind(0, &right).await;
        let mut posted = record("a", 6, -700, "COFFEE CORNER", false);
        if named {
            posted = replacing(posted, "hold");
        }
        fed.tell(0, vec![posted], &["hold"]).await;

        fed.unbind(0).await;
        fed.bind(0, &wrong).await;

        assert_once(&fed, &wrong, &case).await;
    }
}

/// Parted from records that are in two transactions by now, one is not put with either for
/// being older: what they say decides.
#[tokio::test]
async fn a_record_parted_from_two_places_is_placed_by_what_it_says() {
    let mut fed = fed().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    let coffee = |id| record(id, 5, -700, "COFFEE CORNER", false);
    let third = bound_link(&fed.world, &wrong).await;
    let c = record("c", 20, -701, "78", false);
    apply(&fed.world, &third, vec![c], &[], Coverage::Delta).await;
    fed.tell(0, vec![coffee("a")], &[]).await;
    fed.tell(1, vec![coffee("b")], &[]).await;
    let (older, both) = (fed.id_of("c").await, fed.id_of("a").await);
    let (ledger, alice) = (&fed.world.ledger, &fed.world.alice);
    ledger.merge(alice, older, both, false).await.unwrap();
    fed.unbind(0).await;
    fed.bind(0, &right).await;
    fed.unmerge("b").await;

    fed.unbind(0).await;
    fed.bind(0, &wrong).await;

    let all = fed.of(&wrong).await;
    assert_eq!(records(holding(&all, "a")), ["a"], "with the older");
    assert_eq!(records(holding(&all, "c")), ["c"]);
    // Matching would join it to `b`, which a person has told apart from another, so it asks.
    let like = holding(&all, "b").id;
    assert_eq!(holding(&all, "a").duplicate_candidates, [like], "not asked");
    assert_eq!(all.len(), 3, "a transaction of no record");
}

/// An un-merge is the last word: nothing brings the two together again.
#[tokio::test]
async fn an_undone_merge_stays_undone_after_a_detour() {
    let mut fed = merged().await;
    let (wrong, right) = (fed.wrong.clone(), fed.right.clone());
    for to in [&right, &wrong] {
        fed.unbind(0).await;
        fed.bind(0, to).await;
    }
    fed.unmerge("a").await;

    for to in [&right, &wrong] {
        fed.unbind(0).await;
        fed.bind(0, to).await;
    }

    let all = fed.of(&wrong).await;
    assert_eq!(all.len(), 2, "merged again");
}
