//! Deleting an imported transaction by hand: only once no bank record explains it any more,
//! none it holds and none a later bind would put back in it (spec §8.4).

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::time::Duration;

use coffer_domain::audit::AuditActor;
use coffer_domain::ids::TransactionId;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{TransactionFlag, TransactionOrigin};
use coffer_server::ledger::LedgerError;
use coffer_server::sync::apply::{AccountBatch, apply_account_batch};
use coffer_store::AccountRecord;

use super::exactly_once::{flagged, holding, note, notes, records};
use super::{
    Link, World, account, advance, apply, bound_link, categorize, category, enter,
    only_transaction, record, transaction_audit, transactions, window, world,
};

/// "Checking", fed by one provider account that reported one purchase with a note on it.
struct Noted {
    world: World,
    account: AccountRecord,
    link: Link,
    id: TransactionId,
}

async fn noted(pending: bool) -> Noted {
    let world = world().await;
    let checking = account(&world).await;
    let link = bound_link(&world, &checking).await;
    let listed = vec![record("a", 10, -1_250, "CORNER SHOP", pending)];
    apply(&world, &link, listed, &[], window()).await;
    let id = only_transaction(&world, checking.id).await.id;
    note(&world, id, "with Sam").await;
    Noted {
        world,
        account: checking,
        link,
        id,
    }
}

impl Noted {
    async fn unbind(&mut self) {
        advance(&self.world);
        let syncs = self.world.server.app_state().sync;
        let own = self.link.provider_account.id;
        let unbound = syncs.unbind(&self.world.alice, own, self.account.id);
        unbound.await.unwrap();
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        self.link.provider_account = tx.get_provider_account(own).await.unwrap();
        self.link.account = None;
    }

    async fn bind_again(&self) {
        advance(&self.world);
        let syncs = self.world.server.app_state().sync;
        let own = self.link.provider_account.id;
        let bound = syncs.bind(&self.world.alice, own, self.account.id);
        bound.await.unwrap();
    }

    /// The bank takes its record back.
    async fn take_back(&self) {
        advance(&self.world);
        apply(&self.world, &self.link, Vec::new(), &["a"], window()).await;
    }

    async fn remove_connection(&self) {
        advance(&self.world);
        let syncs = &self.world.server.sync;
        let removed = syncs.remove_connection(&self.world.alice, self.link.connection);
        removed.await.unwrap();
    }

    async fn delete(&self) -> Result<(), LedgerError> {
        let ledger = &self.world.ledger;
        ledger.delete_transaction(&self.world.alice, self.id).await
    }

    /// Deleting it is refused, in words that hold `words`, and changes nothing.
    async fn assert_refused(&self, case: &str, words: &str) {
        let before = transactions(&self.world, self.account.id).await;
        let Err(LedgerError::Conflict(_, says)) = self.delete().await else {
            panic!("{case}: it is not a conflict");
        };
        assert!(says.contains(words), "{case}: it says something else");
        let after = transactions(&self.world, self.account.id).await;
        assert!(after == before, "{case}: the refusal changed it");
    }

    async fn held(&self) -> usize {
        let mut tx = self.world.server.store.begin_read().await.unwrap();
        let held = tx.held_sources(self.link.provider_account.id).await;
        held.unwrap().len()
    }
}

/// Whichever way the bank's record went, the person deletes what is left, and it is audited as
/// theirs.
#[tokio::test]
async fn one_no_record_explains_is_deleted_and_audited() {
    for case in [
        "withdrawn while bound",
        "withdrawn, then unbound",
        "unbound, then withdrawn",
        "a hold of a removed connection",
        "unbound, then a hold of a removed connection",
        "unbound, then posted at a removed connection",
    ] {
        let mut left = noted(case != "unbound, then posted at a removed connection").await;
        match case {
            "withdrawn while bound" => left.take_back().await,
            "withdrawn, then unbound" => {
                left.take_back().await;
                left.unbind().await;
            }
            "unbound, then withdrawn" => {
                left.unbind().await;
                left.take_back().await;
            }
            "a hold of a removed connection" => left.remove_connection().await,
            _ => {
                left.unbind().await;
                left.remove_connection().await;
            }
        }
        let kept = only_transaction(&left.world, left.account.id).await;
        assert!(kept.id == left.id && kept.sources.is_empty(), "{case}");
        assert_eq!(kept.origin, TransactionOrigin::Imported, "{case}");
        assert_eq!(kept.flags, [TransactionFlag::SourceRemoved], "{case}");
        let held = left.held().await;

        let deleted = left.delete().await;

        assert!(deleted.is_ok(), "{case}: refused");
        let all = transactions(&left.world, left.account.id).await;
        assert!(all.is_empty(), "{case}: it stays");
        assert_eq!(left.held().await, held, "{case}: a record is lost");
        let audit = transaction_audit(&left.world).await;
        let gone = audit
            .iter()
            .find(|one| one.action == "transaction.delete" && one.entity_id == left.id.to_string());
        let by_alice = matches!(
            &gone.unwrap().actor,
            AuditActor::Member { member, .. } if *member == left.world.alice.member
        );
        assert!(by_alice, "{case}: audited as someone else's");
    }
}

/// What the bank took back while the account was unbound doesn't return with the next bind.
#[tokio::test]
async fn a_bind_brings_back_nothing_of_one_deleted() {
    let mut left = noted(true).await;
    left.unbind().await;
    left.take_back().await;
    left.delete().await.unwrap();

    left.bind_again().await;

    let all = transactions(&left.world, left.account.id).await;
    assert!(all.is_empty(), "it is back");
}

/// While its record is held, a bind would bring the purchase back without the note: it is
/// refused, and that bind puts the record back in it as if nobody had asked.
#[tokio::test]
async fn one_whose_record_is_held_stays_for_the_next_bind() {
    for (case, pending) in [("a hold", true), ("a posted one", false)] {
        let mut left = noted(pending).await;
        left.assert_refused(&format!("{case}, bound"), "only manual transactions")
            .await;
        left.unbind().await;

        left.assert_refused(&format!("{case}, unbound"), "bound again")
            .await;
        assert_eq!(left.held().await, 1, "{case}: its record is lost");

        left.bind_again().await;
        let back = only_transaction(&left.world, left.account.id).await;
        assert!(back.id == left.id, "{case}: another transaction");
        assert_eq!(notes(&back), Some("with Sam"), "{case}");
        assert_eq!(records(&back), ["a"], "{case}");
        assert!(back.flags.is_empty(), "{case}: flagged");
        left.assert_refused(&format!("{case}, bound again"), "only manual transactions")
            .await;
    }
}

/// What a person entered is theirs to delete while the bank's record of it is held: the next
/// bind brings the record in as the bank's own.
#[tokio::test]
async fn one_entered_by_hand_goes_while_its_record_is_held() {
    let world = world().await;
    let checking = account(&world).await;
    let entered = enter(&world, &checking, 10, -1_250).await;
    let link = bound_link(&world, &checking).await;
    let listed = vec![record("a", 10, -1_250, "CORNER SHOP", false)];
    apply(&world, &link, listed, &[], window()).await;
    let all = transactions(&world, checking.id).await;
    let reported = holding(&all, "a").id;
    let merged = world.ledger.merge(&world.alice, entered, reported, false);
    merged.await.unwrap();
    let mut left = Noted {
        world,
        account: checking,
        link,
        id: entered,
    };
    left.unbind().await;

    left.delete().await.unwrap();

    assert_eq!(left.held().await, 1, "the bank's record is lost");
    left.bind_again().await;
    let back = only_transaction(&left.world, left.account.id).await;
    assert!(back.id != entered && !back.entered_by_hand);
    assert_eq!(records(&back), ["a"]);
}

/// Its splits go with it, and what was asked about it is over for the other side.
#[tokio::test]
async fn what_hangs_on_it_goes_or_is_released() {
    let left = noted(true).await;
    let shop = category(&left.world, "Shop").await;
    categorize(&left.world, left.id, &[(shop, -1_250)]).await;
    left.take_back().await;
    // Other words, so the bank's next record is asked about and not joined.
    let next = vec![record("b", 11, -1_250, "BISTRO", false)];
    apply(&left.world, &left.link, next, &[], window()).await;
    let all = transactions(&left.world, left.account.id).await;
    assert!(all.len() == 2 && all.iter().any(flagged), "nothing asked");

    left.delete().await.unwrap();

    let other = only_transaction(&left.world, left.account.id).await;
    assert_eq!(records(&other), ["b"]);
    assert!(!flagged(&other), "still asked about one that is gone");
    let asked = &other.duplicate_candidates;
    assert!(asked.is_empty(), "it still names one that is gone");
}

/// A leg stays until a person ends its link, as one entered by hand does.
#[tokio::test]
async fn a_leg_stays_until_its_link_is_removed() {
    let left = noted(true).await;
    let savings = account(&left.world).await;
    let other = enter(&left.world, &savings, 10, 1_250).await;
    let (ledger, alice) = (&left.world.ledger, &left.world.alice);
    let link = ledger.create_transfer_link(alice, left.id, other, None);
    let link = link.await.unwrap();
    left.take_back().await;
    left.assert_refused("linked", "remove the link first").await;

    ledger.remove_transfer_link(alice, link.id).await.unwrap();

    left.delete().await.unwrap();
    let stays = only_transaction(&left.world, savings.id).await;
    assert!(stays.id == other, "the other leg went too");
}

/// A sync that holds the write lock puts a record back in it first: the deletion, asked for
/// while there was none, sees that record.
#[tokio::test]
async fn a_record_that_comes_back_meanwhile_keeps_it() {
    let left = noted(true).await;
    left.take_back().await;
    let store = &left.world.server.store;
    let mut sync = store.begin().await.unwrap();
    let ledger = left.world.ledger.clone();
    let (alice, id) = (left.world.alice, left.id);
    let deleting = tokio::spawn(async move { ledger.delete_transaction(&alice, id).await });
    // Long enough for the deletion to wait for the lock. Were it not, this still passes.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let batch = AccountBatch {
        provider_account: left.link.provider_account.clone(),
        account: left.link.account.clone(),
        transactions: vec![record("b", 11, -1_250, "CORNER SHOP", false)],
        removed: Vec::new(),
        coverage: window(),
        unusable: Vec::new(),
    };
    let now = left.world.server.clock.now();
    let applied = apply_account_batch(&mut sync, now, left.link.connection, batch);
    applied.await.unwrap();
    sync.commit().await.unwrap();

    let deleted = deleting.await.unwrap();

    assert!(
        matches!(deleted, Err(LedgerError::Conflict(..))),
        "deleted under a bank's record"
    );
    let kept = only_transaction(&left.world, left.account.id).await;
    assert!(kept.id == left.id, "another transaction");
    assert_eq!(records(&kept), ["b"]);
}
