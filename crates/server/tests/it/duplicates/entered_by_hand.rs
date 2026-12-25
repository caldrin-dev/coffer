//! A purchase entered by hand that a bank reports too (spec §8.4, M9): a sync asks about it, so
//! does entering it, and merging the two keeps what the person did, whatever the bank does later.

mod asked_again;
mod carried;
mod handed_back;
mod withdrawn;

use axum::http::StatusCode;
use coffer_domain::audit::AuditValue;
use coffer_domain::ids::TransactionId;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{ReviewStatus, SplitInput, TransactionOrigin};
use coffer_server::ledger::transactions::{NewManualTransactionInput, Patch, TransactionPatch};
use coffer_server::sync::apply::{AccountBatch, Coverage, apply_account_batch};
use coffer_store::{AccountRecord, TransactionRecord};
use jiff::civil::date;
use serde_json::json;

use super::transfer_links::{linked, the_other_side};
use super::{
    Link, World, account, apply, before, category, dismiss, get, holding, last_event, link, merge,
    patch, record, send, transactions, unmerge, world,
};

pub(super) async fn enter(
    world: &World,
    account: &AccountRecord,
    day: i8,
    minor_units: i64,
) -> TransactionId {
    let input = NewManualTransactionInput {
        account: account.id,
        posted_on: date(2026, 10, day),
        minor_units,
        description: "Lunch".into(),
        payee: Some("Corner cafe".into()),
        memo: None,
        notes: Some("with Sam".into()),
    };
    let entered = world
        .ledger
        .create_manual_transaction(&world.alice, input, None);
    entered.await.unwrap().id
}

/// A lunch of 12.50 entered on the 2nd in an account then linked, and what the bank says of it.
async fn lunch(pending: bool) -> (World, Link, TransactionId, TransactionId) {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 2, -1_250).await;
    let link = link(&world, &checking).await;
    apply(
        &world,
        &link,
        vec![record("a", 3, -1_250, "CAFE 0042", pending)],
    )
    .await;
    let imported = holding(&world, &link, "a").await.id;
    (world, link, entered, imported)
}

/// The bank takes back the record `id`.
pub(super) async fn take_back(world: &World, link: &Link, id: &str) {
    let batch = AccountBatch {
        provider_account: link.provider_account.clone(),
        account: Some(link.account.clone()),
        transactions: Vec::new(),
        removed: vec![id.into()],
        coverage: Coverage::Delta,
        unusable: Vec::new(),
    };
    let mut tx = world.server.store.begin().await.unwrap();
    let now = world.server.clock.now();
    apply_account_batch(&mut tx, now, link.connection, batch)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// How many questions name `id`, on either side.
async fn questions(world: &World, link: &Link, id: TransactionId) -> usize {
    let all = transactions(world, link.account.id).await;
    let own = |one: &&TransactionRecord| one.id == id;
    let listed = all.iter().find(own).unwrap().duplicate_candidates.len();
    let listing = all
        .iter()
        .filter(|one| one.duplicate_candidates.contains(&id));
    listed + listing.count()
}

#[tokio::test]
async fn a_new_record_and_a_new_amount_are_asked_about_once() {
    let (world, link, entered, imported) = lunch(false).await;
    assert_eq!(get(&world, imported).await.duplicate_candidates, [entered]);

    let dinner = |amount| record("b", 9, amount, "BISTRO", false);
    apply(&world, &link, vec![dinner(-4_000)]).await;
    let bistro = holding(&world, &link, "b").await.id;
    assert_eq!(questions(&world, &link, bistro).await, 0);

    // One whose amount becomes that of a purchase entered by hand.
    let world = super::world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 9, -4_500).await;
    let link = super::link(&world, &checking).await;
    apply(&world, &link, vec![dinner(-4_000)]).await;
    assert_eq!(questions(&world, &link, entered).await, 0, "another amount");
    apply(&world, &link, vec![dinner(-4_500)]).await;
    assert_eq!(questions(&world, &link, entered).await, 1, "with its tip");
    apply(&world, &link, vec![dinner(-4_500)]).await;
    assert_eq!(questions(&world, &link, entered).await, 1, "reported again");
}

#[tokio::test]
async fn entering_what_a_bank_reported_before_is_asked_about() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let link = link(&world, &checking).await;
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", false)]).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(link.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();

    let entered = enter(&world, &checking, 2, -1_250).await;

    let imported = holding(&world, &link, "a").await.id;
    assert_eq!(get(&world, entered).await.duplicate_candidates, [imported]);
}

/// Another lunch of the same price, entered once the bank no longer reports the account: the
/// first had its question, and a person entered both, so they are two.
#[tokio::test]
async fn one_entered_beside_one_already_merged_is_not_asked_about() {
    let (world, link, entered, imported) = lunch(false).await;
    merge(&world, entered, json!({"duplicate": imported})).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(link.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();

    let another = enter(&world, &link.account, 2, -1_250).await;

    assert_eq!(questions(&world, &link, another).await, 0);
}

#[tokio::test]
async fn what_is_no_duplicate_is_never_asked_again() {
    let (world, link, entered, imported) = lunch(false).await;
    assert_eq!(questions(&world, &link, entered).await, 1, "asked");
    let (status, _) = dismiss(&world, imported).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(questions(&world, &link, entered).await, 0, "dismissed");

    for text in ["CAFE 0042 SPRINGFIELD", "CORNER CAFE LUNCH"] {
        apply(&world, &link, vec![record("a", 3, -1_250, text, false)]).await;
        assert_eq!(questions(&world, &link, entered).await, 0, "reworded");
    }
}

/// Those that stood twice before coffer asked: the next sync asks about them, even one that
/// brings nothing, and the one after doesn't bring back what was answered.
#[tokio::test]
async fn what_stood_twice_before_the_upgrade_is_asked_about_once() {
    let (world, link, entered, imported) = lunch(false).await;
    for (sql, id) in [
        (
            "DELETE FROM duplicate_candidates WHERE transaction_id = ?",
            imported.to_string(),
        ),
        (
            "UPDATE transactions SET flag_possible_duplicate = 0 WHERE id = ?",
            imported.to_string(),
        ),
        (
            "INSERT INTO entered_by_hand_unasked (account_id) VALUES (?)",
            link.account.id.to_string(),
        ),
    ] {
        let store = &world.server.store;
        store.execute_unchecked_for_tests(sql, &id).await.unwrap();
    }
    assert_eq!(questions(&world, &link, entered).await, 0, "in silence");

    apply(&world, &link, Vec::new()).await;
    assert_eq!(questions(&world, &link, entered).await, 1, "asked");
    apply(&world, &link, Vec::new()).await;
    assert_eq!(questions(&world, &link, entered).await, 1, "asked twice");

    dismiss(&world, imported).await;
    apply(&world, &link, Vec::new()).await;
    assert_eq!(questions(&world, &link, entered).await, 0, "answered");
}

/// Two of one day and amount, entered in the other order than the bank reports them.
#[tokio::test]
async fn words_choose_between_purchases_of_one_day() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let mut entered = Vec::new();
    for words in ["Bakery", "Flower stall"] {
        let input = NewManualTransactionInput {
            account: checking.id,
            posted_on: date(2026, 10, 2),
            minor_units: -1_250,
            description: words.into(),
            payee: None,
            memo: None,
            notes: None,
        };
        let ledger = &world.ledger;
        let made = ledger.create_manual_transaction(&world.alice, input, None);
        entered.push(made.await.unwrap().id);
    }
    let link = link(&world, &checking).await;
    let reported = |id, words| record(id, 3, -1_250, words, false);
    let both = vec![reported("a", "FLOWER STALL 7"), reported("b", "THE BAKERY")];
    apply(&world, &link, both).await;

    for (id, other) in [("a", entered[1]), ("b", entered[0])] {
        let asked = holding(&world, &link, id).await.duplicate_candidates;
        assert!(asked == [other], "{id} is asked about with the other one");
    }
}

/// Worked on before the bank reports it, it is still asked about, and a merge either way keeps
/// the work: its goal, category and assignee, or the transfer it is a leg of.
#[tokio::test]
async fn one_worked_on_is_asked_about_and_a_merge_keeps_the_work() {
    for (case, leg, person_first) in [
        ("split, into theirs", false, true),
        ("split, into the bank's", false, false),
        ("a leg, into theirs", true, true),
        ("a leg, into the bank's", true, false),
    ] {
        let world = world().await;
        let checking = account(&world, "Checking").await;
        let entered = enter(&world, &checking, 2, -1_250).await;
        if leg {
            let inflow = the_other_side(&world, 1_250).await;
            linked(&world, entered, inflow).await;
        } else {
            let (food, home) = (
                category(&world, "Food").await,
                category(&world, "Home").await,
            );
            let goal = json!({
                "name": "Roof",
                "category": home,
                "amount": {"minor_units": 100_000, "currency": "USD"},
                "direction": "outflow",
                "schedule": {"type": "goal", "start_on": "2026-01-01", "due_on": "2027-01-01"},
            });
            let uri = "/api/v1/plan-items";
            let (status, goal) = send(&world, &world.write, uri, Some(goal), None).await;
            assert_eq!(status, StatusCode::CREATED, "{case}");
            let part = |category, minor_units, goal| SplitInput {
                category,
                minor_units,
                goal,
            };
            let goal = serde_json::from_value(goal["id"].clone()).unwrap();
            let work = TransactionPatch {
                assignee: Patch::Set(world.alice.member.into()),
                splits: Some(vec![part(food, -250, None), part(home, -1_000, Some(goal))]),
                ..TransactionPatch::default()
            };
            patch(&world, entered, work).await;
        }
        let before = get(&world, entered).await;
        let link = link(&world, &checking).await;
        let reported = record("a", 3, -1_250, "CAFE 0042", false);
        apply(&world, &link, vec![reported]).await;
        let imported = holding(&world, &link, "a").await.id;
        assert_eq!(questions(&world, &link, entered).await, 1, "{case}");

        let (target, duplicate) = if person_first {
            (entered, imported)
        } else {
            (imported, entered)
        };
        let (status, _) = merge(&world, target, json!({"duplicate": duplicate})).await;

        assert_eq!(status, StatusCode::OK, "{case}");
        let after = get(&world, entered).await;
        assert_eq!(after.sources.len(), 1, "{case}: it holds the record");
        assert!(after.splits == before.splits, "{case}: its parts");
        assert!(after.assignee == before.assignee, "{case}: its assignee");
        let transfer = |one: &TransactionRecord| one.transfer_link.map(|side| side.id);
        assert!(transfer(&after) == transfer(&before), "{case}: its link");
        assert_eq!(transfer(&after).is_some(), leg, "{case}");
    }
}

/// Split and reviewed, it is asked about, and merged either way it keeps all of that while the
/// bank says the rest.
#[tokio::test]
async fn merging_either_way_keeps_the_persons_work_and_follows_the_bank() {
    for (case, person_first) in [("into theirs", true), ("into the bank's", false)] {
        let (world, link, entered, imported) = lunch(true).await;
        let food = category(&world, "Food").await;
        let split = SplitInput {
            category: food,
            minor_units: -1_250,
            goal: None,
        };
        let work = TransactionPatch {
            review: Some(ReviewStatus::Reviewed),
            splits: Some(vec![split]),
            ..TransactionPatch::default()
        };
        patch(&world, entered, work).await;

        let (target, duplicate) = if person_first {
            (entered, imported)
        } else {
            (imported, entered)
        };
        let (status, merged) = merge(&world, target, json!({"duplicate": duplicate})).await;
        assert_eq!(status, StatusCode::OK, "{case}");
        assert_eq!(merged["id"], entered.to_string(), "{case}");
        assert_eq!(merged["entered_by_hand"], true, "{case}");
        let all = transactions(&world, link.account.id).await;
        assert_eq!(all.len(), 1, "{case}");
        let shown = &all[0];
        assert!(shown.flags.is_empty(), "{case}");
        assert!(
            shown.pending && shown.posted_on == date(2026, 10, 3),
            "{case}"
        );
        assert_eq!(shown.raw_description.as_str(), "CAFE 0042", "{case}");

        // It posts with a tip, under a new id, as an imported one.
        let mut posted = record("b", 4, -1_400, "CAFE 0042", false);
        posted.replaces_provider_id = Some("a".into());
        apply(&world, &link, vec![posted]).await;
        let all = transactions(&world, link.account.id).await;
        assert_eq!(all.len(), 1, "{case}: posted");
        let shown = &all[0];
        assert!(!shown.pending && shown.amount_minor == -1_400, "{case}");
        assert_eq!(shown.splits[0].minor_units, -1_400, "{case}");
        assert_eq!(shown.splits[0].category, food, "{case}");
        assert_eq!(shown.review, ReviewStatus::Reviewed, "{case}");
        let notes = shown
            .notes
            .as_ref()
            .map(coffer_domain::transactions::Notes::as_str);
        assert_eq!(notes, Some("with Sam"), "{case}");
        let payee = shown
            .payee
            .as_ref()
            .map(coffer_domain::transactions::Payee::as_str);
        assert_eq!(payee, Some("Corner cafe"), "{case}");

        let deleted = world.ledger.delete_transaction(&world.alice, entered);
        assert!(deleted.await.is_err(), "{case}: it holds a record");
    }
}

#[tokio::test]
async fn work_on_both_sides_is_never_dropped_unasked() {
    let (world, link, entered, imported) = lunch(false).await;
    let note = TransactionPatch {
        notes: Patch::Set("on the bank's".into()),
        ..TransactionPatch::default()
    };
    patch(&world, imported, note).await;

    for (case, target, duplicate, discard) in [
        ("into theirs", entered, imported, false),
        ("into the bank's", imported, entered, false),
        // It says to drop the person's, which stays: not the other one's instead.
        ("into the bank's, discarding", imported, entered, true),
    ] {
        let body = json!({"duplicate": duplicate, "discard_duplicate_state": discard});
        let (status, problem) = merge(&world, target, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{case}");
        assert_eq!(problem["code"], "merge_conflict", "{case}");
        let says = problem["detail"].as_str().unwrap();
        assert!(says.contains("discard_duplicate_state"), "{case}");
        let names_the_way = says.contains("merge into the one entered by hand");
        assert_eq!(names_the_way, target == imported, "{case}: what works");
    }
    assert_eq!(transactions(&world, link.account.id).await.len(), 2);
    let body = json!({"duplicate": imported, "discard_duplicate_state": true});
    let (status, merged) = merge(&world, entered, body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(merged["notes"], "with Sam");
}

/// The one that would be deleted holds nothing but that a person typed it: the refusal says
/// that, not that it has work of its own.
#[tokio::test]
async fn deleting_a_bare_entry_is_refused_as_that() {
    let (world, link, entered, imported) = lunch(false).await;
    merge(&world, entered, json!({"duplicate": imported})).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(link.provider_account.id).await.unwrap();
    tx.commit().await.unwrap();
    let input = NewManualTransactionInput {
        account: link.account.id,
        posted_on: date(2026, 10, 2),
        minor_units: -1_250,
        description: "Lunch".into(),
        payee: None,
        memo: Some("table 4".into()),
        notes: None,
    };
    let bare = world
        .ledger
        .create_manual_transaction(&world.alice, input, None);
    let bare = bare.await.unwrap().id;

    let (status, problem) = merge(&world, entered, json!({"duplicate": bare})).await;

    assert_eq!(status, StatusCode::CONFLICT);
    let says = problem["detail"].as_str().unwrap();
    assert!(says.contains("was entered by hand too"), "why");
    assert!(says.contains("discard_duplicate_state"), "what works");
    let body = json!({"duplicate": bare, "discard_duplicate_state": true});
    let (status, _) = merge(&world, entered, body).await;
    assert_eq!(status, StatusCode::OK);
    let gone = last_event(&world, bare, "transaction.merged").await;
    assert!(
        before(&gone, "memo") == AuditValue::Text("table 4".into()),
        "the log keeps the memo"
    );
}

#[tokio::test]
async fn un_merging_gives_each_its_own_and_tells_them_apart() {
    let (world, link, entered, imported) = lunch(false).await;
    merge(&world, entered, json!({"duplicate": imported})).await;
    let source = get(&world, entered).await.sources[0].id;

    let (status, moved) = unmerge(&world, entered, source, None).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(moved["description"], "CAFE 0042");
    let left = get(&world, entered).await;
    assert_eq!(left.origin, TransactionOrigin::Manual);
    assert_eq!(left.raw_description.as_str(), "Lunch");
    assert_eq!(left.posted_on, date(2026, 10, 2));
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", false)]).await;
    assert_eq!(questions(&world, &link, entered).await, 0, "answered");
}

/// Two alike, merged crosswise: the others are asked about together at once. Whether the two
/// entered are one stays asked too, until the bank's other one is the second: it listed both.
#[tokio::test]
async fn what_a_merge_leaves_over_is_paired_again() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let first = enter(&world, &checking, 2, -400).await;
    let second = enter(&world, &checking, 2, -400).await;
    let link = link(&world, &checking).await;
    let coffee = |id| record(id, 2, -400, "CAFE", false);
    apply(&world, &link, vec![coffee("a"), coffee("b")]).await;
    let all = transactions(&world, checking.id).await;
    let of_second = |one: &&TransactionRecord| one.duplicate_candidates == [second];
    let asks_second = all.iter().find(of_second).unwrap().id;

    merge(&world, first, json!({"duplicate": asks_second})).await;

    let mut left = all.iter().filter(|one| one.id != asks_second);
    let left = left.find(|one| !one.entered_by_hand).unwrap().id;
    assert_eq!(questions(&world, &link, left).await, 1, "with the second");
    assert_eq!(questions(&world, &link, first).await, 1, "with the second");
    assert_eq!(questions(&world, &link, second).await, 2);

    merge(&world, second, json!({"duplicate": left})).await;

    assert_eq!(questions(&world, &link, first).await, 0, "the bank says so");
    assert_eq!(questions(&world, &link, second).await, 0, "nothing is left");
}
