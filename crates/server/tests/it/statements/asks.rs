//! Equal purchases of which one carries a person's work, and changed lines that could be either's
//! (§5): the plan asks, and never chooses by the order of ids or of the file.

use coffer_domain::ids::{AccountId, StatementOperationId, TransactionId};
use coffer_server::sync::SyncError;
use coffer_server::sync::statements::{
    ChangedLines, ImportError, ImportRequest, Imported, Pick, Preview, Target,
};

use super::{COFFEE, LAYOUT, STORE, World, counts, file, world};

/// Two equal purchases, of which the second has a note.
async fn twins(world: &World) -> (AccountId, [TransactionId; 2]) {
    let card = world.card(&[STORE, STORE]).await;
    let two = world.purchases(card).await;
    let mut ids = [two[0].id, two[1].id];
    ids.sort();
    world.note(ids[1], "for the kitchen").await;
    (card, ids)
}

/// How many entries are clear, then how many entries and purchases each question has.
fn questions(preview: &Preview) -> (u32, Vec<(usize, usize)>) {
    preview.changed.as_ref().map_or((0, vec![]), |changed| {
        let sets = changed.unclear.iter();
        let sets = sets.map(|one| (one.entries.len(), one.purchases.len()));
        (changed.count, sets.collect())
    })
}

async fn answer(
    world: &World,
    card: AccountId,
    text: &str,
    changed: Option<ChangedLines>,
    picks: &[Pick],
) -> Result<Imported, ImportError> {
    let into = Target::Account(card);
    let plan = world.preview(text, Some(&into)).await?.plan;
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &plan,
        content: text.as_bytes(),
        changed,
        picks,
        into,
    };
    world.imports.import(&world.alice, &LAYOUT, &request).await
}

async fn amounts(world: &World, ids: [TransactionId; 2]) -> [i64; 2] {
    let store = &world.server.store;
    let [one, other] = ids.map(|id| store.get_transaction(id));
    [
        one.await.unwrap().amount_minor,
        other.await.unwrap().amount_minor,
    ]
}

#[tokio::test]
async fn the_plan_asks_which_of_two_equal_purchases_changed() {
    let tipped = STORE.replace("12.00", "14.40");
    let text = file(&[COFFEE, &tipped]);
    let replace = Some(ChangedLines::Replace);
    for (case, picked, expected, new) in [
        ("the one with the note", Some(1), [-1200, -1440], 1),
        ("the other", Some(0), [-1440, -1200], 1),
        ("neither", None, [-1200, -1200], 2),
    ] {
        let world = world().await;
        let (card, ids) = twins(&world).await;
        let into = Target::Account(card);
        let preview = world.preview(&text, Some(&into)).await.unwrap();
        assert_eq!(questions(&preview), (0, vec![(1, 2)]), "{case}");
        let set = &preview.changed.unwrap().unclear[0];
        let entry = set.entries[0].0.clone();
        assert_eq!(set.entries[0].1.amount_minor, -1440);
        assert_eq!(set.purchases[0].1.buyer.as_deref(), Some("Ada"));
        let pick = Pick {
            entry: entry.clone(),
            replaces: picked.map(|at: usize| ids[at]),
        };

        let unsaid = answer(&world, card, &text, None, &[]).await;
        assert!(matches!(unsaid, Err(ImportError::ChoiceNeeded)), "{case}");
        let unsaid = answer(&world, card, &text, replace, &[]).await;
        assert!(matches!(unsaid, Err(ImportError::PicksNeeded)), "{case}");
        let of_another = Pick {
            entry: "another".into(),
            ..pick.clone()
        };
        let into_another = Pick {
            entry,
            replaces: Some(TransactionId::new()),
        };
        let twice = [pick.clone(), pick.clone()];
        for (choice, picks) in [
            (replace, vec![pick.clone(), of_another]),
            (replace, vec![into_another]),
            (replace, twice.to_vec()),
            (Some(ChangedLines::KeepBoth), vec![pick.clone()]),
        ] {
            let refused = answer(&world, card, &text, choice, &picks).await;
            let invalid = matches!(refused, Err(ImportError::Sync(SyncError::Invalid(_))));
            assert!(invalid, "{case}");
        }
        assert_eq!(amounts(&world, ids).await, [-1200, -1200], "{case}");

        let done = answer(&world, card, &text, replace, &[pick]).await;
        let done = counts(&done.unwrap());
        assert_eq!(done, [new, 2 - new, 0, 0], "{case}");
        assert_eq!(amounts(&world, ids).await, expected, "{case}");
        let purchases = world.purchases(card).await;
        let noted = purchases.iter().filter(|one| one.notes.is_some());
        let noted: Vec<_> = noted.map(|one| one.id).collect();
        assert_eq!(noted, [ids[1]], "{case}");
    }
}

#[tokio::test]
async fn a_note_since_the_preview_refuses_a_plan_that_did_not_ask() {
    let world = world().await;
    let card = world.card(&[STORE, STORE]).await;
    let into = Target::Account(card);
    let text = file(&[COFFEE, &STORE.replace("12.00", "14.40")]);
    let preview = world.preview(&text, Some(&into)).await.unwrap();
    // Nobody's work is on either: whichever it is, it is the same.
    assert_eq!(questions(&preview), (1, vec![]));
    let first = world.purchases(card).await[0].id;
    world.note(first, "for the kitchen").await;
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &preview.plan,
        content: text.as_bytes(),
        changed: Some(ChangedLines::Replace),
        picks: &[],
        into,
    };
    let stale = world.imports.import(&world.alice, &LAYOUT, &request).await;
    assert!(matches!(stale, Err(ImportError::PlanChanged)));
}

#[tokio::test]
async fn the_plan_asks_only_what_matters() {
    let tipped = STORE.replace("12.00", "14.40");
    let more = STORE.replace("12.00", "13.20");
    let later = more.replace("11-30", "12-01");
    for (case, rows, clear, unclear) in [
        // Each gets the same line, whichever way.
        ("two equal lines", vec![&*tipped, &tipped], 2, vec![]),
        ("two lines", vec![&*tipped, &more], 0, vec![(2, 2)]),
        ("reversed", vec![&*more, &tipped], 0, vec![(2, 2)]),
        // The second would be left with whichever the first didn't take.
        ("one a day later", vec![&*tipped, &later], 0, vec![(2, 2)]),
        ("one", vec![&*tipped], 0, vec![(1, 2)]),
    ] {
        let world = world().await;
        let (card, _) = twins(&world).await;
        let into = Target::Account(card);
        let preview = world.preview(&file(&rows), Some(&into)).await.unwrap();
        assert_eq!(questions(&preview), (clear, unclear), "{case}");
    }

    // Two lines may be the new version of the only one.
    let world = world().await;
    let card = world.card(&[STORE]).await;
    let noted = world.purchases(card).await[0].id;
    world.note(noted, "for the kitchen").await;
    let text = file(&[&tipped, &more]);
    let into = Target::Account(card);
    let preview = world.preview(&text, Some(&into)).await.unwrap();
    assert_eq!(questions(&preview), (0, vec![(2, 1)]));
}
