//! Lines that look like changed versions of purchases already there (§5), and purchases that a
//! file shows are two (§5.1).

use coffer_domain::ids::{SourceRecordId, StatementOperationId, TransactionId};
use coffer_server::sync::statements::{ChangedLines, ImportError, Target};
use jiff::civil::date;

use super::{COFFEE, REFUND, STORE, World, counts, file, new_card, world};

async fn change(world: &World, text: &str, into: &Target, choice: ChangedLines) -> [u32; 4] {
    let operation = StatementOperationId::new();
    let done = world.try_import(operation, text, Some(choice), into).await;
    counts(&done.unwrap())
}

struct Case {
    name: &'static str,
    there: &'static [&'static str],
    file: &'static [&'static str],
    changed: u32,
    /// What is spent if replaced, and if both are kept.
    spent: (i64, i64),
}

const CASES: [Case; 9] = [
    Case {
        name: "another wording, a day later, in the next file",
        there: &["2026-11-29,2026-11-30,ACME ONLINE,,Bought,1250.00,Ada"],
        file: &["2026-11-29,2026-12-01,ACME STORE,,Bought,1250.00,Ada"],
        changed: 1,
        spent: (125_000, 250_000),
    },
    Case {
        name: "with the tip",
        there: &["2026-11-29,2026-11-30,CAFE,,Bought,45.00,Ada"],
        file: &["2026-11-29,2026-11-30,CAFE,,Bought,54.00,Ada"],
        changed: 1,
        spent: (5_400, 9_900),
    },
    Case {
        name: "a coffee a day, each in its month's file",
        there: &["2026-11-30,2026-11-30,COFFEE,,Bought,4.50,Ada"],
        file: &["2026-12-01,2026-12-01,COFFEE,,Bought,4.50,Ada"],
        changed: 0,
        spent: (900, 900),
    },
    Case {
        name: "a cafe and a bakery, made the same day",
        there: &["2026-11-29,2026-11-30,CAFE,,Bought,20.00,Ada"],
        file: &["2026-11-29,2026-12-01,BAKERY,,Bought,20.00,Ada"],
        changed: 1,
        spent: (2_000, 4_000),
    },
    Case {
        name: "another wording and amount",
        there: &["2026-11-29,2026-11-30,CAFE,,Bought,45.00,Ada"],
        file: &["2026-11-29,2026-11-30,CAFE BAR,,Bought,54.00,Ada"],
        changed: 0,
        spent: (9_900, 9_900),
    },
    Case {
        name: "a purchase and its refund",
        there: &["2026-11-29,2026-11-30,CAFE,,Bought,45.00,Ada"],
        file: &["2026-11-29,2026-11-30,CAFE,,Returned,-45.00,Ada"],
        changed: 0,
        spent: (0, 0),
    },
    Case {
        name: "4 days apart",
        there: &["2026-11-25,2026-11-26,CAFE,,Bought,45.00,Ada"],
        file: &["2026-11-25,2026-11-30,CAFE,,Bought,45.00,Ada"],
        changed: 1,
        spent: (4_500, 9_000),
    },
    Case {
        name: "5 days apart",
        there: &["2026-11-24,2026-11-25,CAFE,,Bought,45.00,Ada"],
        file: &["2026-11-24,2026-11-30,CAFE,,Bought,45.00,Ada"],
        changed: 0,
        spent: (9_000, 9_000),
    },
    Case {
        name: "a buyer on each of three, and one more",
        there: &[
            "2026-11-29,2026-11-30,FARE,,Bought,1.00,",
            "2026-11-29,2026-11-30,FARE,,Bought,1.00,",
            "2026-11-29,2026-11-30,FARE,,Bought,1.00,",
        ],
        file: &[
            "2026-11-29,2026-11-30,FARE,,Bought,1.00,Ada",
            "2026-11-29,2026-11-30,FARE,,Bought,1.00,Ada",
            "2026-11-29,2026-11-30,FARE,,Bought,1.00,Ada",
            "2026-11-29,2026-11-30,FARE,,Bought,1.00,Ada",
        ],
        changed: 0,
        spent: (700, 700),
    },
];

#[tokio::test]
async fn changed_lines_are_told_before_the_tap() {
    for case in &CASES {
        let text = file(case.file);
        for (choice, spent) in [
            (ChangedLines::Replace, case.spent.0),
            (ChangedLines::KeepBoth, case.spent.1),
        ] {
            let world = world().await;
            let account = world.card(case.there).await;
            let card = Target::Account(account);
            let before = world.spent(account).await;
            let preview = world.preview(&text, Some(&card)).await.unwrap();
            let changed = preview.changed.as_ref();
            let count = changed.map_or(0, |changed| changed.count);
            assert_eq!(count, case.changed, "{}", case.name);
            if case.changed == preview.to_add
                && let Some(changed) = changed
            {
                let adds = match choice {
                    ChangedLines::Replace => changed.replacing_adds_minor,
                    ChangedLines::KeepBoth => changed.keeping_adds_minor,
                };
                assert_eq!(adds, spent - before, "{}", case.name);
            }
            if case.changed > 0 {
                let operation = StatementOperationId::new();
                let unsaid = world.try_import(operation, &text, None, &card).await;
                let refused = matches!(unsaid, Err(ImportError::ChoiceNeeded));
                assert!(refused, "{}", case.name);
                assert_eq!(world.spent(account).await, before, "{}", case.name);
            }
            change(&world, &text, &card, choice).await;
            assert_eq!(world.spent(account).await, spent, "{}", case.name);

            // The line is there now, and so is the old one: neither file adds anything.
            let preview = world.preview(&text, Some(&card)).await.unwrap();
            assert_eq!(preview.to_add, 0, "{}", case.name);
            assert!(preview.changed.is_none(), "{}", case.name);
            let old = world.preview(&file(case.there), Some(&card)).await.unwrap();
            assert_eq!(old.to_add, 0, "{}", case.name);
            world.import(&file(case.there), &card).await;
            assert_eq!(world.spent(account).await, spent, "{}", case.name);
        }
    }
}

#[tokio::test]
async fn a_replaced_purchase_keeps_what_a_person_did() {
    let world = world().await;
    let account = world.card(&[STORE, COFFEE]).await;
    let card = Target::Account(account);
    let before = world.purchases(account).await;
    world.note(before[1].id, "for the kitchen").await;

    let tipped = STORE.replace("12.00", "14.40");
    let text = file(&[COFFEE, &tipped, REFUND]);
    let preview = world.preview(&text, Some(&card)).await.unwrap();
    let changed = preview.changed.unwrap();
    assert_eq!((changed.count, changed.first.len()), (1, 1));
    assert_eq!(changed.first[0].purchase, before[1].id);
    let amounts = (
        changed.first[0].old.amount_minor,
        changed.first[0].new.amount_minor,
    );
    assert_eq!(amounts, (-1200, -1440));

    let done = change(&world, &text, &card, ChangedLines::Replace).await;
    assert_eq!(done, [1, 1, 1, 0]);
    let after = world.purchases(account).await;
    assert_eq!(after.len(), 3);
    assert_eq!(after[0], before[0]);
    assert_eq!((after[1].id, after[1].amount_minor), (before[1].id, -1440));
    assert_eq!(after[1].sources.len(), 2);
    let notes = after[1].notes.as_ref().unwrap();
    assert_eq!(notes.as_str(), "for the kitchen");
}

/// A dollar café and a bakery of the same amount, in a file each.
const CAFE: &str = "2026-11-28,2026-11-29,CAFE,,Bought,12.00,Ada";
const BAKERY: &str = "2026-11-30,2026-12-01,BAKERY,,Bought,12.00,Ada";

#[tokio::test]
async fn a_file_that_lists_both_says_a_merge_was_wrong() {
    let world = world().await;
    let account = world.card(&[CAFE]).await;
    let card = Target::Account(account);
    world.import(&file(&[BAKERY]), &card).await;
    let two = world.purchases(account).await;
    let (cafe, bakery) = (two[0].id, two[1].id);
    let ledger = &world.server.ledger;
    ledger
        .merge(&world.alice, cafe, bakery, false)
        .await
        .unwrap();
    assert_eq!(world.spent(account).await, 1200);
    assert!(remembers_merge(&world, cafe).await);

    let both = file(&[CAFE, BAKERY]);
    let preview = world.preview(&both, Some(&card)).await.unwrap();
    assert_eq!((preview.to_add, preview.merged_but_two), (0, vec![cafe]));
    let done = world.import(&both, &card).await;
    assert_eq!(done.receipt.merged_but_two, [cafe]);

    let merged = world.purchases(account).await;
    let record = merged[0]
        .sources
        .iter()
        .find(|one| one.fields.posted_on == date(2026, 12, 1));
    let record = record.unwrap().id;
    let parted = ledger.unmerge(&world.alice, cafe, record, None).await;
    let parted = parted.unwrap().id;
    assert_eq!(world.spent(account).await, 2400);
    assert!(!remembers_merge(&world, cafe).await);
    let again = world.import(&both, &card).await;
    assert!(again.known && again.receipt.merged_but_two.is_empty());

    // One import lists both: they can't be merged again.
    let refused = ledger.merge(&world.alice, cafe, parted, false).await;
    assert!(refused.is_err());
    assert_eq!(world.spent(account).await, 2400);
}

/// The record of `purchase` that says `amount_minor`.
async fn record(world: &World, purchase: TransactionId, amount_minor: i64) -> SourceRecordId {
    let held = world.server.store.get_transaction(purchase).await.unwrap();
    let mut held = held.sources.into_iter();
    let found = held.find(|one| one.fields.amount_minor == amount_minor);
    found.unwrap().id
}

#[tokio::test]
async fn a_merge_is_remembered_until_one_purchase_is_left() {
    let world = world().await;
    let ledger = &world.server.ledger;
    let alice = &world.alice;
    let account = world.card(&[STORE]).await;
    let card = Target::Account(account);
    let store = world.purchases(account).await[0].id;
    let tipped = file(&[&STORE.replace("12.00", "14.40")]);
    let done = change(&world, &tipped, &card, ChangedLines::Replace).await;
    assert_eq!(done, [0, 1, 0, 0]);
    // A line that replaces another is no merge.
    assert!(!remembers_merge(&world, store).await);

    world.import(&file(&[COFFEE]), &card).await;
    let coffee = world.purchases(account).await[0].id;
    ledger.merge(alice, store, coffee, false).await.unwrap();
    assert!(remembers_merge(&world, store).await);
    let its = record(&world, store, -450).await;
    let coffee = ledger.unmerge(alice, store, its, None).await.unwrap().id;
    // What is left is one purchase and its changed line.
    assert!(!remembers_merge(&world, store).await);

    // A merge goes with its purchase into another one.
    world.import(&file(&[REFUND]), &card).await;
    let refund = world.purchases(account).await[2].id;
    ledger.merge(alice, coffee, refund, false).await.unwrap();
    ledger.merge(alice, store, coffee, false).await.unwrap();
    let its = record(&world, store, -450).await;
    ledger.unmerge(alice, store, its, None).await.unwrap();
    assert!(remembers_merge(&world, store).await);
    let its = record(&world, store, 325).await;
    ledger.unmerge(alice, store, its, None).await.unwrap();
    assert!(!remembers_merge(&world, store).await);

    // Someone parts a changed line from the old one, then merges the two: that is a merge.
    let old = record(&world, store, -1200).await;
    let old = ledger.unmerge(alice, store, old, None).await.unwrap().id;
    assert!(!remembers_merge(&world, store).await);
    assert!(!remembers_merge(&world, old).await);
    ledger.merge(alice, store, old, false).await.unwrap();
    assert!(remembers_merge(&world, store).await);
}

#[tokio::test]
async fn a_changed_line_is_the_same_purchase_without_its_first_record() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    let card = Target::Account(account);
    let store = world.purchases(account).await[0].id;
    for amount in ["14.40", "15.00"] {
        let text = file(&[&STORE.replace("12.00", amount)]);
        let done = change(&world, &text, &card, ChangedLines::Replace).await;
        assert_eq!(done, [0, 1, 0, 0]);
    }
    // As undoing the first import takes its record.
    let first = record(&world, store, -1200).await.to_string();
    let forget = "DELETE FROM transaction_sources WHERE id = ?";
    let forgotten = world
        .server
        .store
        .execute_unchecked_for_tests(forget, &first);
    forgotten.await.unwrap();
    assert!(!remembers_merge(&world, store).await);

    world.import(&file(&[COFFEE]), &card).await;
    let coffee = world.purchases(account).await[0].id;
    let ledger = &world.server.ledger;
    let merged = ledger.merge(&world.alice, store, coffee, false).await;
    merged.unwrap();
    assert!(remembers_merge(&world, store).await);
}

/// Whether coffer knows that a person made `transaction` of several statement purchases.
async fn remembers_merge(world: &World, transaction: TransactionId) -> bool {
    let mut tx = world.server.store.begin_read().await.unwrap();
    tx.merged_from_statements(transaction).await.unwrap()
}

#[tokio::test]
async fn a_purchase_entered_by_hand_is_asked_about() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    let entered = world.enter(account, date(2026, 11, 30), -1200).await;
    let done = world.import(&file(&[STORE]), &card).await;
    assert_eq!((counts(&done), done.receipt.to_check), ([1, 0, 0, 0], 1));
    let line = world.purchases(account).await[1].id;
    let ledger = &world.server.ledger;
    let kept = ledger.merge(&world.alice, entered, line, false).await;
    assert_eq!(kept.unwrap().id, entered);
    let again = world.import(&file(&[STORE, COFFEE]), &card).await;
    assert_eq!((counts(&again), again.receipt.to_check), ([0, 0, 2, 0], 0));

    // Entered after its line landed, it is asked about there and then.
    let world = self::world().await;
    let account = world.card(&[COFFEE, STORE]).await;
    let line = world.purchases(account).await[1].id;
    let entered = world.enter(account, date(2026, 11, 30), -1200).await;
    let asked = world.server.store.get_transaction(entered).await.unwrap();
    assert_eq!(asked.duplicate_candidates, [line]);
    assert!(asked.entered_by_hand);
}

#[tokio::test]
async fn a_file_of_another_card_is_hinted_at() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    let other = file(&["2026-11-20,2026-11-30,TAXI,,Bought,80.00,Bea"]);
    let hinted = world.preview(&other, None).await.unwrap();
    assert_eq!(
        (hinted.account, hinted.looks_like_another),
        (Some(account), true)
    );
    let new = world.preview(&other, Some(&new_card())).await.unwrap();
    assert!(!new.looks_like_another);
}
