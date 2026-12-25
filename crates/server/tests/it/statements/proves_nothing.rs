//! An undone file proves nothing (the statement import design, §6): two purchases that only it
//! listed both, and that resemble each other, are asked about as if it had never come, if another
//! file lists one of them.

use std::time::Instant;

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_server::sync::statements::{ImportError, Imported};
use coffer_store::TransactionRecord;
use jiff::civil::date;

use super::guards::contents;
use super::{COFFEE, STORE, World, world};

const FIFTEEN: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,15.00,Ada";
const TIPPED: &str = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
/// The same, cleared in the next month.
const NEXT_MONTH: &str = "2026-11-29,2026-12-01,ACME STORE,Acme,Bought,14.40,Ada";

impl World {
    /// The only purchases of 12.00 and of 14.40.
    async fn twelve_and_tipped(&self, account: AccountId) -> [TransactionId; 2] {
        let mut two = Vec::new();
        for minor in [1_200, 1_440] {
            let all = self.costing(account, minor).await;
            assert_eq!(all.len(), 1);
            two.push(all[0].id);
        }
        two.try_into().unwrap()
    }

    /// A file with 12.00 and `tipped`, then one with each. The first one, and the two purchases.
    async fn both_then_each(&self, tipped: &str) -> (Imported, AccountId, [TransactionId; 2]) {
        let (both, account) = self.first(&[STORE, tipped]).await;
        self.land(&[STORE], account).await;
        self.land(&[tipped], account).await;
        let two = self.twelve_and_tipped(account).await;
        assert!(!self.asks(two[0], two[1]).await);
        (both, account, two)
    }
}

/// The smallest example of the design: 14.40 may be 12.00 with the tip, and once the file that
/// listed both is undone nothing says that they are two.
#[tokio::test]
async fn two_that_only_the_undone_file_listed_both_are_asked_about() {
    let world = world().await;
    let (both, account, [twelve, tipped]) = world.both_then_each(TIPPED).await;

    let preview = world.undo_preview(both.receipt.id).await;
    assert_eq!((preview.removed, preview.in_another_file), (0, 2));
    assert_eq!(preview.asked_again, 1);
    world.undo(both.receipt.id).await;

    assert!(world.asks(twelve, tipped).await);
    let asked = world.audited("transaction.possible_duplicate", tipped);
    let other = world.audited("transaction.possible_duplicate", twelve);
    assert_eq!(asked.await + other.await, 1, "once, in the audit log");
    assert_eq!(world.undo_preview(both.receipt.id).await.asked_again, 0);
    // They are two again once the file is.
    let again = world.land(&[STORE, TIPPED], account).await;
    assert_eq!((again.receipt.new, again.receipt.to_check), (0, 0));
    assert!(!world.asks(twelve, tipped).await);
}

#[tokio::test]
async fn two_that_a_person_told_apart_are_not_asked_about_again() {
    let world = world().await;
    let (_, account) = world.first(&[STORE]).await;
    world.land(&[TIPPED], account).await;
    let [twelve, tipped] = world.twelve_and_tipped(account).await;
    let ledger = &world.server.ledger;
    let two = [twelve];
    let told = ledger.dismiss_duplicate(&world.alice, tipped, &two).await;
    told.unwrap();
    let both = world.land(&[STORE, TIPPED], account).await;

    assert_eq!(world.undo_preview(both.receipt.id).await.asked_again, 0);
    world.undo(both.receipt.id).await;
    assert!(!world.asks(twelve, tipped).await);
}

/// The file that still lists both came after the preview: what the person agreed to isn't what
/// would happen, though no purchase changed.
#[tokio::test]
async fn two_that_another_file_lists_both_are_not_asked_about() {
    let world = world().await;
    let (both, account, [twelve, tipped]) = world.both_then_each(TIPPED).await;
    let stale = world.undo_preview(both.receipt.id).await;
    assert_eq!(stale.asked_again, 1);
    let other = world.land(&[STORE, TIPPED, COFFEE], account).await;
    let before = contents(&world).await;
    let undone = world
        .imports
        .undo(&world.alice, both.receipt.id, &stale.plan);
    assert!(matches!(undone.await, Err(ImportError::PlanChanged)));
    assert!(contents(&world).await == before, "it did something");

    assert_eq!(world.undo_preview(both.receipt.id).await.asked_again, 0);
    world.undo(both.receipt.id).await;
    assert!(!world.asks(twelve, tipped).await);

    // Until that one is undone too.
    assert_eq!(world.undo_preview(other.receipt.id).await.asked_again, 1);
    world.undo(other.receipt.id).await;
    assert!(world.asks(twelve, tipped).await);
}

/// 14.40 stays for its note alone, and the file that lists 12.00 may be about the same purchase. If
/// that file had no reason to list 14.40, they don't resemble each other (§5).
#[tokio::test]
async fn one_that_only_a_note_keeps_is_asked_about_beside_one_of_another_file() {
    for (other, asked) in [(TIPPED, 1), (NEXT_MONTH, 0)] {
        let world = world().await;
        let (_, account) = world.first(&[STORE]).await;
        let both = world.land(&[STORE, other], account).await;
        let [twelve, tipped] = world.twelve_and_tipped(account).await;
        world.note(tipped, "with Bea").await;
        let preview = world.undo_preview(both.receipt.id).await;
        assert_eq!((preview.kept.len(), preview.in_another_file), (1, 1));
        assert_eq!(preview.asked_again, asked);
        world.undo(both.receipt.id).await;
        assert_eq!(world.asks(twelve, tipped).await, asked == 1);
    }
}

/// Neither of the files left had a reason to list the other purchase, so only the same day and
/// amount would make a question of them (§5). Without any file left, nothing does.
#[tokio::test]
async fn two_of_two_months_are_not_asked_about() {
    let world = world().await;
    let (both, account, [twelve, tipped]) = world.both_then_each(NEXT_MONTH).await;
    assert_eq!(world.undo_preview(both.receipt.id).await.asked_again, 0);
    world.undo(both.receipt.id).await;
    assert!(!world.asks(twelve, tipped).await);
    assert_eq!(world.purchases(account).await.len(), 2);

    let world = super::world().await;
    let (both, account) = world.first(&[STORE, NEXT_MONTH]).await;
    let [twelve, tipped] = world.twelve_and_tipped(account).await;
    for one in [twelve, tipped] {
        world.note(one, "with Bea").await;
    }
    let preview = world.undo_preview(both.receipt.id).await;
    assert_eq!((preview.kept.len(), preview.asked_again), (2, 0));
    world.undo(both.receipt.id).await;
    assert!(!world.asks(twelve, tipped).await);
}

/// Two of 12.00 and 14.40, then a file with 12.00 and 14.40 that is about the second 12.00, as the
/// first was 15.00 then. Once the second goes with the undone file, that file is about the first
/// and lists it beside 14.40.
#[tokio::test]
async fn a_line_that_moves_still_proves_that_they_are_two() {
    let world = world().await;
    let (all, account) = world.first(&[STORE, STORE, TIPPED]).await;
    let first = world.costing(account, 1_200).await;
    let first = first.iter().find(|one| {
        let record = &one.sources[0].provider_txn_id;
        record.as_str().ends_with(":1")
    });
    let first = first.unwrap().id;
    world.land(&[FIFTEEN], account).await;
    let fifteen = world.costing(account, 1_500).await[0].clone();
    world.merge(first, fifteen.id).await;
    world.land(&[STORE, TIPPED], account).await;
    world.part(first, fifteen.sources[0].id).await;

    let preview = world.undo_preview(all.receipt.id).await;
    assert_eq!((preview.removed, preview.asked_again), (1, 0));
    world.undo(all.receipt.id).await;
    let [twelve, tipped] = world.twelve_and_tipped(account).await;
    assert_eq!(twelve, first);
    assert!(!world.asks(twelve, tipped).await);
}

/// For how long the undo that asks the most holds the write lock: 5,000 lines that say the same,
/// each with a note, of which another file lists 8, beside 20,000 purchases.
#[tokio::test]
#[ignore = "measures time, which a busy machine or a debug build makes meaningless"]
#[expect(clippy::print_stdout, reason = "the times are what it is run for")]
async fn the_most_asked_again_measured() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    super::large::plant_older(&world, account).await;
    world.land(&[STORE; 8], account).await;
    let all = world.land(&vec![STORE; 5_000], account).await;
    let sql = "UPDATE transactions SET notes = ? WHERE raw_description = 'ACME STORE'";
    let store = &world.server.store;
    store
        .execute_unchecked_for_tests(sql, "with Bea")
        .await
        .unwrap();
    let started = Instant::now();
    let preview = world.undo_preview(all.receipt.id).await;
    let previewed = started.elapsed();
    let started = Instant::now();
    let undone = world
        .imports
        .undo(&world.alice, all.receipt.id, &preview.plan);
    undone.await.unwrap();
    let took = started.elapsed();
    let (kept, asked) = (preview.kept.len(), preview.asked_again);
    println!("{kept} stay, {asked} pairs: preview {previewed:.2?}, undo {took:.2?}");
}

/// Twelve of one day and amount, all kept, and no file left that lists any: they were twelve lines
/// of one file, and nothing left could count one of them twice.
#[tokio::test]
async fn many_alike_of_the_undone_file_alone_are_not_asked_about() {
    let world = world().await;
    let (all, account) = world.first(&[COFFEE; 12]).await;
    for one in world.purchases(account).await {
        world.note(one.id, "with Bea").await;
    }
    let preview = world.undo_preview(all.receipt.id).await;
    assert_eq!((preview.kept.len(), preview.asked_again), (12, 0));
    world.undo(all.receipt.id).await;
    let all = world.purchases(account).await;
    assert_eq!(all.len(), 12);
    let asked =
        |one: &TransactionRecord| !one.flags.is_empty() || !one.duplicate_candidates.is_empty();
    assert!(!all.iter().any(asked));
}

/// 13 of one day made, amount and wording, which cleared up to 4 days from the last of them.
/// Another file lists the 12 others, the farthest first, and only a note keeps the last one.
#[tokio::test]
async fn of_more_than_the_most_the_nearest_are_asked_about() {
    let near = ["24", "24", "25", "26", "28", "29", "30", "30"];
    let row = |day: &str| {
        let month = if day == "01" { "12" } else { "11" };
        format!("2026-11-20,2026-{month}-{day},ACME STORE,Acme,Bought,12.00,Ada")
    };
    let mut rows: Vec<String> = ["23", "01", "23", "01"].map(row).to_vec();
    rows.extend(near.map(row));
    rows.push(row("27"));
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let world = world().await;
    let (_, account) = world.first(&rows[..12]).await;
    let all = world.land(&rows, account).await;
    let last = world.purchases(account).await;
    let last = last.iter().find(|one| one.posted_on == date(2026, 11, 27));
    let last = last.unwrap().id;
    world.note(last, "with Bea").await;

    assert_eq!(world.undo_preview(all.receipt.id).await.asked_again, 8);
    world.undo(all.receipt.id).await;

    let mut days = Vec::new();
    for one in world.one(last).await.duplicate_candidates {
        days.push(world.one(one).await.posted_on.strftime("%d").to_string());
    }
    days.sort_unstable();
    assert_eq!(days, near);
}

/// Another file lists nine of the twelve: each of the three others is asked about with 8 of these
/// at most, and every one is on the list.
#[tokio::test]
async fn many_alike_are_each_asked_about_with_the_most() {
    let world = world().await;
    let (_, account) = world.first(&[STORE; 9]).await;
    let all = world.land(&[STORE; 12], account).await;
    for one in world.purchases(account).await {
        world.note(one.id, "with Bea").await;
    }
    assert_eq!(world.undo_preview(all.receipt.id).await.asked_again, 24);
    world.undo(all.receipt.id).await;
    let all = world.purchases(account).await;
    let pairs = all.iter().map(|one| one.duplicate_candidates.len());
    assert_eq!(pairs.sum::<usize>(), 24);
    let listed = all.iter().flat_map(|one| &one.duplicate_candidates);
    let listed: std::collections::BTreeSet<_> = listed.collect();
    assert!(
        all.iter()
            .all(|one| !one.flags.is_empty() || listed.contains(&one.id))
    );
}
