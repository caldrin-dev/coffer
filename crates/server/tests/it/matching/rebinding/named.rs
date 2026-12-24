//! A hold still listed beside the bill that names it, their provider account unbound and bound
//! again: the name says they are one purchase, unless a person said they are two.

use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::TransactionRecord;

use super::super::exactly_once::{flagged, holding, note, notes, records, replacing};
use super::super::record;
use super::{Fed, fed};

fn hold() -> NormalizedTransaction {
    record("hold", 1, -4_210, "HARBOR TABLE", true)
}

/// In other words than the hold, so only its name says what it posts.
fn unnamed_bill() -> NormalizedTransaction {
    record("bill", 3, -4_210, "CITY MARKET", false)
}

fn bill() -> NormalizedTransaction {
    replacing(unnamed_bill(), "hold")
}

/// The records of each transaction, sorted.
fn held_by(all: &[TransactionRecord]) -> Vec<Vec<&str>> {
    let mut held: Vec<_> = all.iter().map(records).collect();
    held.sort_unstable();
    held
}

/// Unbinds the first provider and binds it again, to the right account or to the one it was in.
async fn go(fed: &mut Fed, elsewhere: bool) {
    let to = if elsewhere { &fed.right } else { &fed.wrong };
    let to = to.clone();
    fed.unbind(0).await;
    fed.bind(0, &to).await;
}

#[tokio::test]
async fn a_name_never_undoes_what_a_person_told_apart() {
    for elsewhere in [false, true] {
        for noted in [&[][..], &["hold"], &["bill"], &["hold", "bill"]] {
            let case = format!("elsewhere {elsewhere}, noted {noted:?}");
            let mut fed = fed().await;
            fed.tell(0, vec![hold()], &[]).await;
            fed.tell(0, vec![hold(), bill()], &[]).await;
            assert_eq!(held_by(&fed.all().await), [["bill", "hold"]], "{case}");
            fed.unmerge("bill").await;
            for id in noted {
                note(&fed.world, fed.id_of(id).await, id).await;
            }

            go(&mut fed, elsewhere).await;

            let all = fed.all().await;
            assert_eq!(held_by(&all), [["bill"], ["hold"]], "{case}: undone");
            for id in noted {
                assert_eq!(notes(holding(&all, id)), Some(*id), "{case}: crossed");
            }
            assert!(!all.iter().any(flagged), "{case}: asked again");
            fed.tell(0, vec![hold(), bill()], &[]).await;
            assert_eq!(fed.all().await.len(), 2, "{case}: undone by a sync");
        }
    }
}

/// While bound: a bank takes the bill back and lists it under a new id, which names the hold
/// again. The answer is about the new one from then on, so binding again doesn't undo it.
#[tokio::test]
async fn a_bill_under_a_new_id_never_undoes_what_a_person_told_apart() {
    for elsewhere in [None, Some(false), Some(true)] {
        for noted in [&[][..], &["hold"], &["bill"], &["hold", "bill"]] {
            let case = format!("bound again elsewhere {elsewhere:?}, noted {noted:?}");
            let mut fed = fed().await;
            fed.tell(0, vec![hold()], &[]).await;
            fed.tell(0, vec![hold(), bill()], &[]).await;
            fed.unmerge("bill").await;
            for id in noted {
                note(&fed.world, fed.id_of(id).await, id).await;
            }
            let again = record("again", 3, -4_210, "CITY MARKET", false);

            fed.tell(0, vec![hold(), replacing(again, "hold")], &["bill"])
                .await;
            if let Some(elsewhere) = elsewhere {
                go(&mut fed, elsewhere).await;
            }

            let all = fed.all().await;
            assert_eq!(held_by(&all), [["again"], ["hold"]], "{case}: undone");
            for (id, now) in [("hold", "hold"), ("bill", "again")] {
                let written = noted.contains(&id).then_some(id);
                assert_eq!(notes(holding(&all, now)), written, "{case}: crossed");
            }
            assert!(!all.iter().any(flagged), "{case}: asked again");
        }
    }
}

/// Another provider reports both, so what the two left stays where it is and they are placed
/// as new.
#[tokio::test]
async fn a_name_never_undoes_an_answer_about_transactions_that_stay_behind() {
    let mut fed = fed().await;
    let right = fed.right.clone();
    fed.tell(0, vec![hold()], &[]).await;
    fed.tell(0, vec![hold(), bill()], &[]).await;
    fed.unmerge("bill").await;
    let also = vec![
        record("other hold", 1, -4_210, "HARBOR TABLE", true),
        record("other bill", 3, -4_210, "CITY MARKET", false),
    ];
    fed.tell(1, also, &[]).await;
    let shared = held_by(&fed.all().await).concat().len();
    assert_eq!((fed.all().await.len(), shared), (2, 4), "not both shared");

    fed.unbind(0).await;
    fed.bind(0, &right).await;

    let here = fed.of(&right).await;
    assert_eq!(held_by(&here), [["bill"], ["hold"]], "undone");
    assert!(!here.iter().any(flagged), "asked again");
}

/// The bill came while the provider account was unbound, and named the hold at once or later.
#[tokio::test]
async fn a_bill_held_beside_the_hold_it_names_takes_its_transaction() {
    let cases = [false, true].map(|at_once| [(at_once, false), (at_once, true)]);
    for (at_once, elsewhere) in cases.concat() {
        for noted in [false, true] {
            let case = format!("at once {at_once}, elsewhere {elsewhere}, noted {noted}");
            let mut fed = fed().await;
            let to = if elsewhere { &fed.right } else { &fed.wrong };
            let to = to.clone();
            fed.tell(0, vec![hold()], &[]).await;
            let id = fed.id_of("hold").await;
            if noted {
                note(&fed.world, id, "mine").await;
            }
            fed.unbind(0).await;
            if !at_once {
                fed.tell(0, vec![hold(), unnamed_bill()], &[]).await;
            }
            fed.tell(0, vec![hold(), bill()], &[]).await;

            fed.bind(0, &to).await;

            let all = fed.all().await;
            assert_eq!(held_by(&all), [["bill", "hold"]], "{case}");
            assert_eq!(notes(&all[0]), noted.then_some("mine"), "{case}");
            assert!(!all[0].pending && all[0].account == to.id, "{case}");
            assert!(!flagged(&all[0]), "{case}: asked about itself");
            assert!(!noted || all[0].id == id, "{case}: another transaction");
        }
    }
}

/// Each has a transaction of its own, since the bill named the hold only later. Bound to
/// another account they are one, unless a person wrote on both.
#[tokio::test]
async fn a_transaction_that_moves_with_the_bill_that_names_it_is_settled() {
    for noted in [&[][..], &["hold"], &["bill"], &["hold", "bill"]] {
        for elsewhere in [false, true] {
            let case = format!("elsewhere {elsewhere}, noted {noted:?}");
            let mut fed = fed().await;
            fed.tell(0, vec![hold()], &[]).await;
            fed.tell(0, vec![hold(), unnamed_bill()], &[]).await;
            fed.tell(0, vec![hold(), bill()], &[]).await;
            assert_eq!(fed.all().await.len(), 2, "{case}: one before");
            for id in noted {
                note(&fed.world, fed.id_of(id).await, id).await;
            }

            go(&mut fed, elsewhere).await;

            let all = fed.all().await;
            for id in noted {
                assert_eq!(notes(holding(&all, id)), Some(*id), "{case}: its note");
            }
            // The same account only puts back the bill a person wrote on, as it was.
            let as_it_was = !elsewhere && noted.contains(&"bill");
            if !as_it_was && noted.len() < 2 {
                assert_eq!(held_by(&all), [["bill", "hold"]], "{case}");
                assert!(!all[0].pending, "{case}: still a hold");
                assert!(!flagged(&all[0]), "{case}: asked about itself");
            } else {
                assert_eq!(held_by(&all), [["bill"], ["hold"]], "{case}");
                assert!(all.iter().any(flagged), "{case}: nobody is asked");
            }
        }
    }
}

/// The right account has the purchase already, from another provider: the bill joins it, and the
/// hold it names goes along.
#[tokio::test]
async fn a_named_hold_goes_where_its_bill_joins() {
    for noted in [&[][..], &["hold"], &["other"], &["hold", "other"]] {
        for held in [false, true] {
            let case = format!("noted {noted:?}, bill held {held}");
            let mut fed = fed().await;
            let right = fed.right.clone();
            fed.unbind(1).await;
            fed.bind(1, &right).await;
            fed.tell(
                1,
                vec![record("other", 3, -4_210, "CITY MARKET", false)],
                &[],
            )
            .await;
            // Of another amount, so that the transaction kept may take the bill's.
            let small = || record("hold", 1, -100, "HARBOR TABLE", true);
            fed.tell(0, vec![small()], &[]).await;
            if !held {
                fed.tell(0, vec![small(), unnamed_bill()], &[]).await;
                fed.tell(0, vec![small(), bill()], &[]).await;
            }
            for id in noted {
                note(&fed.world, fed.id_of(id).await, id).await;
            }
            fed.unbind(0).await;
            fed.tell(0, vec![small(), bill()], &[]).await;

            fed.bind(0, &right).await;

            assert!(fed.of(&fed.wrong).await.is_empty(), "{case}: left behind");
            let here = fed.of(&right).await;
            for id in noted {
                assert_eq!(notes(holding(&here, id)), Some(*id), "{case}: its note");
            }
            if noted.len() < 2 {
                assert_eq!(held_by(&here), [["bill", "hold", "other"]], "{case}");
                assert!(here[0].amount_minor == -4_210, "{case}: its amount");
                assert!(!flagged(&here[0]), "{case}: asked about itself");
            } else {
                // A bill that came while unbound took the hold's place there already.
                let apart = if held {
                    [vec!["bill", "hold"], vec!["other"]]
                } else {
                    [vec!["bill", "other"], vec!["hold"]]
                };
                assert_eq!(held_by(&here), apart, "{case}");
                assert!(here.iter().any(flagged), "{case}: nobody is asked");
            }
        }
    }
}
