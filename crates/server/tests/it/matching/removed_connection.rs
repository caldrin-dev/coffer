//! What the records of a removed connection still say. Nothing can report them again, so a
//! hold among them never posts, changes or goes by itself.

use super::exactly_once::{flagged, holding, note, records};
use super::{
    Link, World, account, actions_for, advance, apply, bind, bound_link, categorize, category,
    enter, only_transaction, record, transaction_audit, transactions, unbound_link, window, world,
};
use coffer_domain::transactions::TransactionFlag;
use coffer_server::sync::apply::{Coverage, SYNC_REASON};
use coffer_store::TransactionRecord;

async fn remove(world: &World, link: &Link) {
    advance(world);
    let removed = world
        .server
        .sync
        .remove_connection(&world.alice, link.connection);
    removed.await.unwrap();
}

/// The holds go in the removal as they would from a fetch that no longer lists them: one
/// nobody touched is deleted, one a person wrote on is kept and flagged, and what posted stays.
#[tokio::test]
async fn a_removed_connection_s_holds_go_as_withdrawn_ones_do() {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let listed = vec![
        record("plain", 10, -100, "BAKERY ONE", true),
        record("noted", 11, -200, "GARDEN TWO", true),
        record("posted", 12, -300, "HARBOR THREE", false),
    ];
    apply(&world, &link, listed, &[], window()).await;
    let all = transactions(&world, checking.id).await;
    let [plain, noted, posted] = ["plain", "noted", "posted"].map(|id| holding(&all, id).id);
    note(&world, noted, "ask about this").await;
    let before = transactions(&world, checking.id).await;

    remove(&world, &link).await;

    let left = transactions(&world, checking.id).await;
    assert_eq!(left.len(), 2, "one hold is deleted");
    let kept = left.iter().find(|one| one.id == noted).unwrap();
    assert_eq!(kept.flags, [TransactionFlag::SourceRemoved]);
    assert!(kept.sources.is_empty(), "the hold's record stays");
    assert!(kept.notes.is_some(), "what a person wrote is lost");
    let still = left.iter().find(|one| one.id == posted);
    assert!(still == Some(holding(&before, "posted")), "what posted");
    for (id, action) in [
        (plain, "transaction.delete"),
        (noted, "transaction.source_removed"),
    ] {
        let last = actions_for(&world, id).await.pop();
        assert_eq!(last.as_deref(), Some(action));
    }
    let audit = transaction_audit(&world).await;
    let gone = audit.iter().find(|one| one.action == "transaction.delete");
    let by_the_sync = matches!(
        &gone.unwrap().actor,
        coffer_domain::audit::AuditActor::System { reason } if reason == SYNC_REASON
    );
    assert!(by_the_sync, "audited as any withdrawn hold");
}

/// An unbound provider account's held holds go too, and what posted stays held.
#[tokio::test]
async fn a_removed_connection_s_held_holds_go() {
    let world = world().await;
    let link = unbound_link(&world).await;
    let listed = vec![
        record("hold", 10, -100, "BAKERY ONE", true),
        record("posted", 12, -300, "HARBOR THREE", false),
    ];
    apply(&world, &link, listed, &[], window()).await;

    remove(&world, &link).await;

    let mut tx = world.server.store.begin_read().await.unwrap();
    let held = tx.held_sources(link.provider_account.id).await.unwrap();
    let held: Vec<&str> = held
        .iter()
        .map(|one| one.provider_txn_id.as_str())
        .collect();
    assert_eq!(held, ["posted"]);
}

/// A hold two providers list is the other one's once the first is removed: it stays, showing
/// what that one says.
#[tokio::test]
async fn a_hold_another_provider_lists_stays_with_that_one() {
    let world = world().await;
    let checking = account(&world).await;
    let first = bound_link(&world, &checking).await;
    let second = bound_link(&world, &checking).await;
    let hold = record("a", 10, -500, "ACME STORE", true);
    apply(&world, &first, vec![hold], &[], window()).await;
    advance(&world);
    let hold = record("b", 10, -500, "ACME STORE 0042", true);
    apply(&world, &second, vec![hold], &[], window()).await;
    let shared = only_transaction(&world, checking.id).await.id;

    remove(&world, &first).await;

    let left = only_transaction(&world, checking.id).await;
    assert!(left.id == shared, "another transaction");
    assert_eq!(records(&left), ["b"]);
    assert_eq!(left.raw_description.as_str(), "ACME STORE 0042");
    assert!(left.flags.is_empty(), "flagged");
}

/// Two purchases were told apart by an answer about a hold among others. It ends with the hold,
/// so what it kept from being asked is asked in the removal, as in a sync that drops the hold.
#[tokio::test]
async fn an_answer_about_a_removed_connection_s_hold_ends_with_it() {
    let world = world().await;
    let checking = account(&world).await;
    let mut links = Vec::new();
    for (id, pending) in [("a", true), ("b", false), ("c", false)] {
        let link = bound_link(&world, &checking).await;
        advance(&world);
        let fare = record(id, 5, -290, "METRO TRANSIT FARE", pending);
        apply(&world, &link, vec![fare], &[], Coverage::Delta).await;
        links.push(link);
    }
    let shared = only_transaction(&world, checking.id).await;
    let mut sources = shared.sources.iter();
    let c = sources.find(|one| one.provider_txn_id == "c").unwrap().id;
    let apart = world.ledger.unmerge(&world.alice, shared.id, c, None).await;
    let alone = apart.unwrap().id;
    let asked = transactions(&world, checking.id).await;
    assert!(!asked.iter().any(flagged), "answered");

    remove(&world, &links[0]).await;

    let left = transactions(&world, checking.id).await;
    assert_eq!(left.len(), 2, "both purchases stay");
    let asks = |one, other| {
        left.iter()
            .any(|row| row.id == one && row.duplicate_candidates == [other])
    };
    assert!(
        asks(shared.id, alone) || asks(alone, shared.id),
        "a silent second transaction"
    );
}

/// A purchase entered by hand was asked about with a hold, the nearest. The hold goes with its
/// connection, so the entered one is asked about with the next nearest, whichever listed the
/// other.
#[tokio::test]
async fn a_removed_connection_s_hold_leaves_its_question_to_the_next_purchase() {
    for entered_first in [true, false] {
        let case = format!("entered first: {entered_first}");
        let world = world().await;
        let checking = account(&world).await;
        let listed = vec![
            record("hold", 5, -290, "ACME STORE", true),
            record("next", 8, -290, "HARBOR TABLE", false),
        ];
        let (link, entered) = if entered_first {
            let entered = enter(&world, &checking, 5, -290).await;
            let link = bound_link(&world, &checking).await;
            apply(&world, &link, listed, &[], window()).await;
            (link, entered)
        } else {
            let mut link = bound_link(&world, &checking).await;
            apply(&world, &link, listed, &[], window()).await;
            let mut tx = world.server.store.begin().await.unwrap();
            tx.end_binding(link.provider_account.id).await.unwrap();
            tx.commit().await.unwrap();
            let entered = enter(&world, &checking, 5, -290).await;
            bind(&world, &mut link, &checking).await;
            (link, entered)
        };
        let all = transactions(&world, checking.id).await;
        assert_eq!(all.len(), 3, "{case}");
        let [held, next] = ["hold", "next"].map(|id| holding(&all, id).id);
        // The later of the two asks.
        let asks = |all: &[TransactionRecord], reported| {
            let (one, other) = if entered_first {
                (reported, entered)
            } else {
                (entered, reported)
            };
            all.iter()
                .any(|row| row.id == one && row.duplicate_candidates == [other])
        };
        assert!(asks(&all, held), "not the nearest, {case}");
        assert!(!asks(&all, next), "two questions about one, {case}");

        remove(&world, &link).await;

        let left = transactions(&world, checking.id).await;
        assert_eq!(left.len(), 2, "the hold stays, {case}");
        assert!(asks(&left, next), "nobody is asked, {case}");
    }
}

/// A hold was told apart from a purchase entered by hand, then held as its account was unbound.
/// The answer ends with it, so the two are asked about in the removal.
#[tokio::test]
async fn an_answer_that_waits_for_a_removed_connection_s_hold_ends_with_it() {
    let world = world().await;
    let checking = account(&world).await;
    let entered = enter(&world, &checking, 5, -290).await;
    let link = bound_link(&world, &checking).await;
    let hold = record("hold", 6, -290, "ACME STORE", true);
    apply(&world, &link, vec![hold], &[], window()).await;
    let imported = holding(&transactions(&world, checking.id).await, "hold").id;
    let answered = world
        .ledger
        .dismiss_duplicate(&world.alice, imported, &[entered])
        .await;
    answered.unwrap();
    let own = link.provider_account.id;
    let syncs = &world.server.sync;
    syncs.unbind(&world.alice, own, checking.id).await.unwrap();
    let all = transactions(&world, checking.id).await;
    assert!(!all.iter().any(flagged), "while it waits");

    remove(&world, &link).await;

    let left = transactions(&world, checking.id).await;
    let kept = left.iter().find(|one| one.id == imported).unwrap();
    assert!(kept.duplicate_candidates == [entered], "nobody is asked");
}

/// A person merged a hold into the purchase they had entered: that is theirs, and stays
/// without the hold's record when the connection is removed.
#[tokio::test]
async fn a_purchase_entered_by_hand_outlives_a_removed_connection_s_hold() {
    let world = world().await;
    let checking = account(&world).await;
    let entered = enter(&world, &checking, 5, -290).await;
    let link = bound_link(&world, &checking).await;
    let hold = record("hold", 6, -290, "ACME STORE", true);
    apply(&world, &link, vec![hold], &[], window()).await;
    let all = transactions(&world, checking.id).await;
    let hold = holding(&all, "hold").id;
    let merged = world.ledger.merge(&world.alice, entered, hold, false).await;
    assert!(merged.unwrap().id == entered, "the bank's side is kept");

    remove(&world, &link).await;

    let left = only_transaction(&world, checking.id).await;
    assert!(left.id == entered, "another transaction");
    assert!(left.entered_by_hand, "no longer theirs");
    assert_eq!(left.flags, [TransactionFlag::SourceRemoved]);
    assert!(left.sources.is_empty(), "the hold's record stays");
    let deleted = world.ledger.delete_transaction(&world.alice, entered).await;
    assert!(deleted.is_ok(), "the person can't delete it");
}

/// One provider holds a purchase, another posts it, and the first is removed. When the second
/// takes the purchase back, no provider says it happened.
#[tokio::test]
async fn a_withdrawn_purchase_is_not_kept_by_a_removed_connection_s_hold() {
    let mut kept = Vec::new();
    for removed_first in [false, true] {
        for categorized in [false, true] {
            let world = world().await;
            let checking = account(&world).await;
            let first = bound_link(&world, &checking).await;
            let second = bound_link(&world, &checking).await;
            let hold = record("a", 10, -8_000, "GARDEN CENTER", true);
            apply(&world, &first, vec![hold], &[], window()).await;
            advance(&world);
            let posted = record("b", 10, -8_000, "GARDEN CENTER", false);
            apply(&world, &second, vec![posted], &[], Coverage::Delta).await;
            let shared = only_transaction(&world, checking.id).await;
            assert_eq!(shared.sources.len(), 2);
            assert!(!shared.pending);
            if categorized {
                let garden = category(&world, "Garden").await;
                categorize(&world, shared.id, &[(garden, -8_000)]).await;
            }
            if removed_first {
                world
                    .server
                    .sync
                    .remove_connection(&world.alice, first.connection)
                    .await
                    .unwrap();
            } else {
                // The control: the first provider drops its hold itself.
                apply(&world, &first, Vec::new(), &[], window()).await;
            }
            advance(&world);

            apply(&world, &second, Vec::new(), &["b"], Coverage::Delta).await;

            let left = transactions(&world, checking.id).await;
            let right = if categorized {
                left.len() == 1 && left[0].flags.contains(&TransactionFlag::SourceRemoved)
            } else {
                left.is_empty()
            };
            if !right {
                kept.push(format!(
                    "connection removed: {removed_first}, categorized: {categorized}"
                ));
            }
        }
    }
    assert_eq!(kept, Vec::<String>::new(), "it still counts as posted");
}

/// The connection is removed while a hold is open, and another provider later posts the charge
/// with a tip. The purchase must not stay twice without a word: the hold goes, or the two are
/// flagged.
#[tokio::test]
async fn a_removed_connection_s_hold_does_not_stand_unasked_beside_its_charge() {
    let mut unasked = Vec::new();
    for (case, day) in [("a tip within 4 days", 12), ("posted 6 days later", 16)] {
        let world = world().await;
        let checking = account(&world).await;
        let first = bound_link(&world, &checking).await;
        let hold = record("a", 10, -10_000, "HARBOR TABLE", true);
        apply(&world, &first, vec![hold], &[], window()).await;
        world
            .server
            .sync
            .remove_connection(&world.alice, first.connection)
            .await
            .unwrap();
        let second = bound_link(&world, &checking).await;
        advance(&world);
        let charge = record("b", day, -11_500, "HARBOR TABLE", false);
        apply(&world, &second, vec![charge], &[], Coverage::Delta).await;

        let left = transactions(&world, checking.id).await;
        let standing = left
            .iter()
            .any(|txn| txn.pending && !txn.flags.contains(&TransactionFlag::SourceRemoved));
        let asked = left
            .iter()
            .any(|txn| txn.flags.contains(&TransactionFlag::PossibleDuplicate));
        if standing && !asked {
            unasked.push(case);
        }
    }
    assert_eq!(unasked, Vec::<&str>::new(), "the hold stayed, unasked");
}
