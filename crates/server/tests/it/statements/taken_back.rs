//! Who takes a statement back, from where and when, and which card is proposed afterwards (the
//! statement import design, §4 and §6).

use std::time::Instant;

use coffer_domain::identity::{Actor, AppLabel, Via};
use coffer_domain::time::Clock as _;
use coffer_server::sync::statements::{ImportError, Target};
use coffer_store::NewAppSession;
use jiff::SignedDuration;

use super::guards::{bank_account, contents};
use super::kept::category;
use super::large::{plant_older, rides};
use super::{COFFEE, REFUND, STORE, counts, file, new_card, world};

const TIPPED: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
const FARE: &str = "2026-11-30,2026-11-30,FARE,,Bought,1.00,Ada";

#[tokio::test]
async fn a_file_shared_again_after_its_undo_goes_to_the_same_card() {
    let world = world().await;
    let text = file(&[STORE]);
    let old = world.import(&file(&[COFFEE]), &new_card()).await;
    let first = world.import(&text, &new_card()).await;
    let (other, card) = (old.receipt.account, first.receipt.account);
    let proposed = || async { world.preview(&text, None).await.unwrap().account };

    // An import that is still in comes before a later one that was undone.
    world.undo(first.receipt.id).await;
    assert_eq!(proposed().await, Some(other));
    world.undo(old.receipt.id).await;
    assert_eq!(proposed().await, Some(card));

    // The plan of what was proposed is good for it, and the person may choose another.
    let again = world.import(&text, &Target::Account(card)).await;
    assert_eq!(counts(&again), [1, 0, 0]);
    world.undo(again.receipt.id).await;
    let elsewhere = world.import(&text, &Target::Account(other)).await;
    assert_eq!(elsewhere.receipt.account, other);
    assert_eq!(world.accounts().await, 2);
    world.undo(elsewhere.receipt.id).await;

    // A closed card isn't proposed, nor one that a bank feeds since.
    world.set_closed(other, true).await;
    assert_eq!(proposed().await, Some(card));
    let bank = bank_account(&world).await;
    let bound = world.server.sync.bind(&world.alice, bank, card).await;
    bound.unwrap();
    assert_eq!(proposed().await, None);
    world.set_closed(other, false).await;
    assert_eq!(proposed().await, Some(other));
}

#[tokio::test]
async fn an_import_into_a_closed_account_is_undone() {
    let world = world().await;
    let (done, account) = world.first(&[COFFEE, STORE]).await;
    let noted = world.costing(account, 1_200).await[0].id;
    world.note(noted, "mine").await;
    world.set_closed(account, true).await;
    let preview = world.undo_preview(done.receipt.id).await;
    assert_eq!((preview.removed, &*preview.kept), (1, &[noted][..]));
    assert_eq!(world.undo(done.receipt.id).await.kept, [noted]);
    assert_eq!(world.purchases(account).await.len(), 1);
}

#[tokio::test]
async fn a_member_undoes_from_the_app() {
    let world = world().await;
    let (done, account) = world.first(&[STORE]).await;
    let now = world.server.clock.now();
    let mut tx = world.server.store.begin().await.unwrap();
    let new = NewAppSession {
        member: world.alice.member,
        label: AppLabel::parse("phone").unwrap(),
        created_at: now,
        waits_until: now.checked_add(SignedDuration::from_mins(1)).unwrap(),
    };
    let session = tx.insert_app_session(new).await.unwrap();
    tx.start_app_session(session, [7; 32], now).await.unwrap();
    tx.commit().await.unwrap();
    let phone = Actor {
        via: Via::App(session),
        ..world.alice
    };
    let import = done.receipt.id;
    let preview = world.imports.undo_preview(&phone, import).await.unwrap();
    assert_eq!(preview.removed, 1);
    let undone = world.imports.undo(&phone, import, &preview.plan).await;
    assert!(undone.unwrap().undone_at.is_some());
    assert_eq!(world.purchases(account).await.len(), 0);
}

/// What comes between a preview and its undo is never undone unseen.
#[tokio::test]
async fn an_undo_does_only_what_its_preview_showed() {
    for merges in [false, true] {
        let world = world().await;
        let (done, account) = world.first(&[STORE]).await;
        let import = done.receipt.id;
        let old = world.purchases(account).await[0].id;
        if merges {
            world.land(&[TIPPED], account).await;
        }
        let shown = world.undo_preview(import).await;
        assert_eq!(shown.removed, 1);
        if merges {
            let tip = world.costing(account, 1_440).await[0].id;
            world.merge(old, tip).await;
        } else {
            world.land(&[STORE, REFUND], account).await;
        }
        let before = contents(&world).await;
        let stale = world.imports.undo(&world.alice, import, &shown.plan).await;
        assert!(matches!(stale, Err(ImportError::PlanChanged)));
        assert!(contents(&world).await == before, "it did something");

        // The next preview says what is so now: nothing goes.
        let next = world.undo_preview(import).await;
        assert_eq!((next.removed, next.kept.len()), (0, usize::from(merges)));
        assert_eq!(next.in_another_file, u32::from(!merges));
        world.undo(import).await;
        assert!(
            world
                .purchases(account)
                .await
                .iter()
                .any(|one| one.id == old)
        );
    }
}

/// For how long an undo that gives purchases back holds the write lock: 500 and 5,000 that a person
/// entered and merged each with its line, 2,000 of them told apart from another one.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn the_most_returned_measured() {
    for many in [500, 5_000] {
        let world = world().await;
        let account = world.card(&[COFFEE]).await;
        plant_older(&world, account).await;
        let rows = rides(many);
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        let all = world.land(&rows, account).await;
        let entered = "INSERT INTO entered_by_hand (transaction_id, posted_on, amount_minor, \
             raw_description) SELECT id, posted_on, amount_minor - 1, 'by hand' FROM transactions \
             WHERE account_id = ? AND raw_description LIKE 'RIDE %'";
        let told = "WITH a AS (SELECT t.id, s.id AS record, t.account_id, t.raw_description \
                 LIKE 'RIDE %' AS ride, row_number() OVER (PARTITION BY t.raw_description \
                 LIKE 'RIDE %' ORDER BY t.id) AS i FROM transactions t \
                 JOIN transaction_sources s ON s.transaction_id = t.id WHERE t.account_id = ?) \
             INSERT INTO kept_apart_records (answer_id, account_id, side, transaction_id, source_id) \
             SELECT printf('0000eeee-0000-7000-8000-%012x', (i - 1) % 2000), account_id, \
                 1 + ride, id, record FROM a WHERE i <= 2000";
        let id = account.to_string();
        for sql in [entered, told] {
            let store = &world.server.store;
            store.execute_unchecked_for_tests(sql, &id).await.unwrap();
        }
        let started = Instant::now();
        let preview = world.undo_preview(all.receipt.id).await;
        let previewed = started.elapsed();
        let started = Instant::now();
        let undone = world
            .imports
            .undo(&world.alice, all.receipt.id, &preview.plan);
        undone.await.unwrap();
        let took = started.elapsed();
        let mut tx = world.server.store.begin_read().await.unwrap();
        let told = tx.kept_apart(account, &[]).await.unwrap();
        let told = told.iter().filter(|side| side.stands).count() / 2;
        println!(
            "{} are given back, {told} answers: preview {previewed:.2?}, undo {took:.2?}",
            preview.returned.len()
        );
    }
}

/// For how long an undo holds the write lock, at most: 5,000 lines go, and with them the records
/// that 4,900 lines of two other files stand for and the payments of 100 bills.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn the_most_moved_lines_measured() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    plant_older(&world, account).await;
    let home = category(&world, "Home").await;
    for minor_units in 101..=200 {
        world.owe(home, minor_units, None).await;
    }
    let rides = rides(100);
    let mut rows = vec![FARE; 4_900];
    rows.extend(rides.iter().map(String::as_str));
    let all = world.land(&rows, account).await;
    for other in [COFFEE, STORE] {
        let mut rows = vec![FARE; 2_450];
        rows.push(other);
        let half = world.land(&rows, account).await;
        // As if the first 2,450 had been merged with corrections when it came.
        let sql = "UPDATE statement_import_lines SET source_id = (SELECT o.id \
             FROM transaction_sources s JOIN transaction_sources o \
             ON o.provider_account_ref = s.provider_account_ref AND o.provider_txn_id = \
             substr(s.provider_txn_id, 1, 68) || (substr(s.provider_txn_id, 69) + 2450) \
             WHERE s.id = statement_import_lines.source_id) WHERE import_id = ? AND source_id IN \
             (SELECT id FROM transaction_sources WHERE description = 'FARE')";
        let import = half.receipt.id.to_string();
        let store = &world.server.store;
        store
            .execute_unchecked_for_tests(sql, &import)
            .await
            .unwrap();
    }
    let paid = || async {
        let records = world.server.store.bill_records().await.unwrap();
        records.payments.len()
    };
    let before = paid().await;
    let started = Instant::now();
    let preview = world.undo_preview(all.receipt.id).await;
    let previewed = started.elapsed();
    let started = Instant::now();
    let undone = world
        .imports
        .undo(&world.alice, all.receipt.id, &preview.plan);
    undone.await.unwrap();
    let took = started.elapsed();
    let after = paid().await;
    println!(
        "{} go, {} stay: preview {previewed:.2?}, undo {took:.2?}, {before} then {after} links",
        preview.removed, preview.in_another_file
    );
}
