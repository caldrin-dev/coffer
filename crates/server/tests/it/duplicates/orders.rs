//! What becomes of the orders of purchases merged, un-merged or deleted by hand (order links
//! design §2).

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use axum::http::StatusCode;
use coffer_domain::identity::{Actor, Scope, TokenName, Via};
use coffer_domain::ids::TransactionId;
use coffer_server::auth::{Check, NewToken};
use coffer_server::ledger::duplicates::MergedRevisions;
use coffer_server::ledger::transactions::TransactionView;
use coffer_server::ledger::{LedgerError, Stale};
use coffer_server::testkit::unlimited_areas;
use coffer_store::SaidBy;
use jiff::SignedDuration;
use serde_json::json;

use super::entered_by_hand::enter;
use super::{
    Link, World, account, apply, get, holding, link, merge, one_each, record, transaction_audit,
    transactions, world,
};
use crate::orders::{
    PATH, WRITES, X, Y, Z, agent, fail_at, give, if_said, list, of, person, said, try_give,
};

/// A purchase of 20.00, one of 21.00, and the bank each came from.
struct Two {
    world: World,
    links: [Link; 2],
    kept: TransactionId,
    gone: TransactionId,
}

async fn two() -> Two {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let links = [link(&world, &checking).await, link(&world, &checking).await];
    let ids = one_each(&world, &[&links[0], &links[1]], &[-2_000, -2_100]).await;
    Two {
        world,
        links,
        kept: ids[0],
        gone: ids[1],
    }
}

impl Two {
    fn by(&self, whose: &str) -> SaidBy {
        let member = self.world.alice.member;
        match whose {
            "person" => person(member),
            _ => agent(member, self.world.write_id),
        }
    }

    async fn give(&self, id: TransactionId, whose: &str, orders: &[&str]) {
        give(&self.world.server, id, orders, self.by(whose)).await;
    }

    async fn list(&self, id: TransactionId) -> Option<(&'static str, Vec<String>)> {
        list(&self.world.server, id).await
    }

    async fn said(&self, id: TransactionId, action: &str, field: &str) -> (String, String) {
        said(&self.world.server, id, action, field).await
    }

    /// Merges as the agent, or as the person: the status and code of the answer.
    async fn merge(&self, whose: &str, discard: bool) -> (u16, String) {
        if whose == "agent" {
            let body = json!({ "duplicate": self.gone, "discard_duplicate_state": discard });
            let (status, body) = merge(&self.world, self.kept, body).await;
            let code = body["code"].as_str().unwrap_or("merged").to_owned();
            return (status.as_u16(), code);
        }
        let expected = MergedRevisions {
            target: Some(self.seen(&self.world.alice, self.kept).await.revision),
            duplicate: Some(self.seen(&self.world.alice, self.gone).await.revision),
        };
        match self.merge_as_read(discard, &expected).await {
            Ok(()) => (200, "merged".to_owned()),
            Err(LedgerError::Conflict(code, _)) => (409, code.as_str().to_owned()),
            Err(other) => panic!("{other}"),
        }
    }

    /// Makes a third purchase the one to merge next: the bank it came from.
    async fn third(&mut self) -> Link {
        let checking = self.links[0].account.clone();
        let third = link(&self.world, &checking).await;
        let hardware = vec![record("p-3", 10, -2_200, "HARDWARE", false)];
        apply(&self.world, &third, hardware).await;
        self.gone = holding(&self.world, &third, "p-3").await.id;
        third
    }

    async fn seen(&self, by: &Actor, id: TransactionId) -> TransactionView {
        self.world.ledger.get_transaction(by, id).await.unwrap()
    }

    /// The person merges, having read the two as `expected` says.
    async fn merge_as_read(
        &self,
        discard: bool,
        expected: &MergedRevisions,
    ) -> Result<(), LedgerError> {
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        let merged = ledger.merge_as_read(alice, self.kept, self.gone, discard, expected);
        merged.await.map(drop)
    }

    /// Un-merges the record of the bank `provider` from the one kept: the purchase it now has,
    /// and whether orders are said to have stayed.
    async fn unmerge(&self, provider: usize) -> (TransactionId, bool) {
        let kept = get(&self.world, self.kept).await;
        let mut sources = kept.sources.iter();
        let connection = self.links[provider].connection;
        let source = sources.find(|one| one.connection == connection).unwrap().id;
        let (ledger, alice) = (&self.world.ledger, &self.world.alice);
        let done = ledger.unmerge_with_orders(alice, self.kept, source, None);
        let done = done.await.unwrap();
        let stayed = done.orders_stayed_on;
        assert!(stayed.is_none_or(|on| on == self.kept), "another purchase");
        (done.created.id, stayed.is_some())
    }
}

const MERGED: (u16, &str) = (200, "merged");

fn is((status, code): &(u16, String), expected: (u16, &str)) -> bool {
    (*status, code.as_str()) == expected
}

#[tokio::test]
async fn the_only_list_is_the_one_kepts_with_who_set_it() {
    for whose in ["agent", "person"] {
        for on_kept in [true, false] {
            let case = format!("{whose}, on the one kept: {on_kept}");
            let two = two().await;
            let id = if on_kept { two.kept } else { two.gone };
            two.give(id, whose, &[X, Y]).await;

            assert!(is(&two.merge("agent", false).await, MERGED), "{case}");

            assert_eq!(two.list(two.kept).await, of(whose, &[X, Y]), "{case}");
            if !on_kept {
                let carried = two.said(two.kept, "transaction.merge", "orders").await;
                assert_eq!(carried, ("null".into(), format!("{X},{Y}")), "{case}");
            }
        }
    }
}

/// An emptied list is a person's decision, so it moves as an order does.
#[tokio::test]
async fn an_emptied_list_moves_too() {
    let two = two().await;
    two.give(two.gone, "person", &[]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));
    assert_eq!(two.list(two.kept).await, of("person", &[]));

    let (apart, stayed) = two.unmerge(1).await;
    assert!(!stayed);
    assert_eq!(two.list(apart).await, of("person", &[]));
    assert_eq!(two.list(two.kept).await, None);
}

#[tokio::test]
async fn a_persons_list_wins_over_a_tokens_and_the_audit_names_what_went() {
    for (kept, gone) in [("person", "agent"), ("agent", "person")] {
        for persons in [&[X][..], &[]] {
            let case = format!("{kept} kept, {} orders", persons.len());
            let two = two().await;
            let orders = |whose| if whose == "person" { persons } else { &[X, Y] };
            two.give(two.kept, kept, orders(kept)).await;
            two.give(two.gone, gone, orders(gone)).await;

            assert!(is(&two.merge("agent", false).await, MERGED), "{case}");

            assert_eq!(two.list(two.kept).await, of("person", persons), "{case}");
            let (id, action) = if gone == "agent" {
                (two.gone, "transaction.merged")
            } else {
                (two.kept, "transaction.merge")
            };
            let (went, _) = two.said(id, action, "orders").await;
            assert_eq!(went, format!("{X},{Y}"), "{case}");
        }
    }
}

#[tokio::test]
async fn two_tokens_lists_are_one_each_order_once() {
    let two = two().await;
    two.give(two.kept, "agent", &[X, Y]).await;
    two.give(two.gone, "agent", &[Y, Z]).await;

    assert!(is(&two.merge("agent", false).await, MERGED));
    assert_eq!(two.list(two.kept).await, of("agent", &[X, Y, Z]));

    // Each gave Y, so each keeps it.
    let (apart, _) = two.unmerge(1).await;
    assert_eq!(two.list(apart).await, of("agent", &[Y, Z]));
    assert_eq!(two.list(two.kept).await, of("agent", &[X, Y]));
}

#[tokio::test]
async fn two_tokens_lists_over_ten_wait_until_one_is_shorter() {
    let two = two().await;
    let many: Vec<String> = (0..10).map(|n| format!("shop.example:N-{n:04}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    two.give(two.kept, "agent", &many).await;
    two.give(two.gone, "agent", &[X]).await;
    for discard in [false, true] {
        let refused = two.merge("agent", discard).await;
        assert!(is(&refused, (409, "conflict")), "discard: {discard}");
        assert_eq!(two.list(two.kept).await, of("agent", &many));
        assert_eq!(two.list(two.gone).await, of("agent", &[X]));
    }

    two.give(two.kept, "agent", &many[1..]).await;
    assert!(is(&two.merge("agent", false).await, MERGED), "ten together");
    assert_eq!(two.list(two.kept).await.unwrap().1.len(), 10);
}

#[tokio::test]
async fn two_peoples_same_lists_are_one() {
    for orders in [&[X, Y][..], &[]] {
        let two = two().await;
        two.give(two.kept, "person", orders).await;
        two.give(two.gone, "person", orders).await;
        assert!(is(&two.merge("agent", false).await, MERGED));
        assert_eq!(two.list(two.kept).await, of("person", orders));

        let (apart, _) = two.unmerge(1).await;
        assert_eq!(two.list(apart).await, of("person", orders), "its own");
        assert_eq!(two.list(two.kept).await, of("person", orders), "its own");
    }
}

#[tokio::test]
async fn only_a_person_discards_one_of_two_peoples_lists_that_differ() {
    for (kept, gone) in [(&[X][..], &[Y][..]), (&[X], &[]), (&[], &[Y])] {
        let case = format!("{} and {}", kept.len(), gone.len());
        let two = two().await;
        two.give(two.kept, "person", kept).await;
        two.give(two.gone, "person", gone).await;
        for (merger, discard) in [("agent", false), ("agent", true), ("person", false)] {
            let refused = two.merge(merger, discard).await;
            let refused = is(&refused, (409, "merge_conflict"));
            assert!(refused, "{case}: {merger}, discard: {discard}");
        }
        assert_eq!(two.list(two.kept).await, of("person", kept), "{case}");
        assert_eq!(two.list(two.gone).await, of("person", gone), "{case}");

        assert!(is(&two.merge("person", true).await, MERGED), "{case}");
        assert_eq!(two.list(two.kept).await, of("person", kept), "{case}");
        let (went, _) = two.said(two.gone, "transaction.merged", "orders").await;
        let named = if gone.is_empty() { "none" } else { Y };
        assert_eq!(went, named, "{case}");
    }
}

/// Discarding is said of the one to be deleted. Entered by hand, that is the one kept, which is no
/// word about the other's.
#[tokio::test]
async fn a_merge_turned_round_discards_no_ones_orders() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 2, -2_000).await;
    let links = [link(&world, &checking).await, link(&world, &checking).await];
    apply(
        &world,
        &links[0],
        vec![record("p", 3, -2_000, "LUNCH", false)],
    )
    .await;
    let reported = holding(&world, &links[0], "p").await.id;
    // Asked with the bank's as the one to keep.
    let two = Two {
        world,
        links,
        kept: reported,
        gone: entered,
    };
    two.give(reported, "person", &[X]).await;
    two.give(entered, "person", &[Y]).await;

    let refused = two.merge("person", true).await;
    assert!(is(&refused, (409, "merge_conflict")));
    assert_eq!(two.list(reported).await, of("person", &[X]));
    assert_eq!(two.list(entered).await, of("person", &[Y]));
}

#[tokio::test]
async fn what_was_entered_by_hand_keeps_its_orders_when_its_record_goes() {
    for entered_has in [None, Some("agent"), Some("person")] {
        let world = world().await;
        let checking = account(&world, "Checking").await;
        let entered = enter(&world, &checking, 2, -2_000).await;
        let links = [link(&world, &checking).await, link(&world, &checking).await];
        apply(
            &world,
            &links[0],
            vec![record("p", 3, -2_000, "LUNCH", false)],
        )
        .await;
        let reported = holding(&world, &links[0], "p").await.id;
        let two = Two {
            world,
            links,
            kept: entered,
            gone: reported,
        };
        if let Some(whose) = entered_has {
            two.give(entered, whose, &[X]).await;
        }
        let banks = if entered_has == Some("person") { X } else { Y };
        two.give(reported, "agent", &[banks]).await;
        assert!(is(&two.merge("agent", false).await, MERGED));

        let (apart, _) = two.unmerge(0).await;

        assert_eq!(two.list(apart).await, of("agent", &[banks]), "the bank's");
        let own = entered_has.and_then(|whose| of(whose, &[X]));
        assert_eq!(two.list(entered).await, own, "{entered_has:?}");
    }
}

/// It holds one bank's record when it takes another's: its own orders are still the entry's.
#[tokio::test]
async fn what_was_entered_by_hand_notes_no_record_on_its_own_orders() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 2, -2_000).await;
    let links = [link(&world, &checking).await, link(&world, &checking).await];
    let ids = one_each(&world, &[&links[0], &links[1]], &[-2_000, -2_100]).await;
    let second = ids[1];
    let mut two = Two {
        world,
        links,
        kept: entered,
        gone: ids[0],
    };
    assert!(is(&two.merge("agent", false).await, MERGED));
    two.give(entered, "agent", &[X]).await;
    two.gone = second;
    two.give(second, "agent", &[Y]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));

    let (apart, stayed) = two.unmerge(0).await;

    assert!(stayed, "nobody is told");
    assert_eq!(two.list(apart).await, None);
    assert_eq!(two.list(entered).await, of("agent", &[X, Y]));
}

/// The design's example: 20.00 absorbed 21.00 with an order.
#[tokio::test]
async fn un_merging_a_record_takes_its_orders_along_with_who_set_them() {
    for whose in ["agent", "person"] {
        let two = two().await;
        two.give(two.gone, whose, &[X]).await;
        assert!(is(&two.merge("agent", false).await, MERGED));

        let (apart, stayed) = two.unmerge(1).await;

        assert!(!stayed, "{whose}");
        assert_eq!(two.list(apart).await, of(whose, &[X]), "{whose}");
        assert_eq!(two.list(two.kept).await, None, "{whose}");
        let left = two.said(two.kept, "transaction.orders_left", "orders");
        assert_eq!(left.await, (X.into(), "null".into()), "{whose}");
        let came = two.said(apart, "transaction.orders_came", "orders");
        assert_eq!(came.await, ("null".into(), X.into()), "{whose}");
    }
}

/// The one kept noted its record too, so un-merging that one leaves the other's orders.
#[tokio::test]
async fn un_merging_the_first_record_takes_its_own_orders_only() {
    let two = two().await;
    two.give(two.kept, "agent", &[X]).await;
    two.give(two.gone, "agent", &[Y]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));

    let (apart, stayed) = two.unmerge(0).await;

    assert!(!stayed);
    assert_eq!(two.list(apart).await, of("agent", &[X]));
    assert_eq!(two.list(two.kept).await, of("agent", &[Y]));
}

/// Nothing says which of its records an order given to a purchase of two is about.
#[tokio::test]
async fn orders_given_to_a_purchase_of_two_records_stay_on_it() {
    let mut two = two().await;
    assert!(is(&two.merge("agent", false).await, MERGED));
    two.give(two.kept, "agent", &[X]).await;
    two.third().await;
    two.give(two.gone, "agent", &[Y]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));

    let (apart, stayed) = two.unmerge(1).await;

    assert!(stayed, "nobody is told");
    assert_eq!(two.list(apart).await, None);
    assert_eq!(two.list(two.kept).await, of("agent", &[X, Y]));
}

/// The first record's list held both orders for a person. Once it left, a person said X alone and
/// an agent Y, and the person isn't said to have decided Y.
#[tokio::test]
async fn a_persons_list_wins_again_over_an_agents_once_the_one_above_both_left() {
    let mut two = two().await;
    two.give(two.kept, "person", &[X, Y]).await;
    two.give(two.gone, "person", &[X]).await;
    assert!(is(&two.merge("person", true).await, MERGED));
    let third = two.third().await;
    two.give(two.gone, "agent", &[Y]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));
    assert_eq!(two.list(two.kept).await, of("person", &[X, Y]));

    let (first, stayed) = two.unmerge(0).await;

    assert!(!stayed);
    assert_eq!(two.list(first).await, of("person", &[X, Y]), "its own");
    assert_eq!(two.list(two.kept).await, of("person", &[X]), "what stays");
    let action = "transaction.orders_left";
    let left = two.said(two.kept, action, "orders").await;
    assert_eq!(left, (format!("{X},{Y}"), "null".into()));
    let dropped = two.said(two.kept, action, "orders_dropped").await;
    assert_eq!(dropped, (Y.into(), "null".into()));

    // As when an agent's list merges into a person's: what lost is gone for good.
    two.links[1] = third;
    let (last, _) = two.unmerge(1).await;
    assert_eq!(two.list(last).await, None, "the agent's");
    assert_eq!(two.list(two.kept).await, of("person", &[X]));
}

#[tokio::test]
async fn a_list_a_person_changed_since_the_merge_stays_whole_and_that_is_said() {
    for (now, case) in [
        (&[X, Y][..], "given"),
        (&[X][..], "kept as it was"),
        (&[][..], "emptied"),
    ] {
        let two = two().await;
        two.give(two.gone, "agent", &[X]).await;
        assert!(is(&two.merge("agent", false).await, MERGED));
        two.give(two.kept, "person", now).await;

        let (apart, stayed) = two.unmerge(1).await;

        // Nothing is said to have stayed where the purchase holds no order.
        assert_eq!(stayed, !now.is_empty(), "{case}: said");
        assert_eq!(two.list(apart).await, None, "{case}");
        assert_eq!(two.list(two.kept).await, of("person", now), "{case}");
        let server = &two.world.server;
        let on = if_said(server, two.kept, "transaction.unmerge", "orders_stayed_on").await;
        let expected = stayed.then(|| two.kept.to_string());
        assert_eq!(on.map(|change| change.1), expected, "{case}: audited");
    }
}

/// An agent that repeats the list doesn't say anew what came with which record.
#[tokio::test]
async fn an_agent_repeating_the_list_leaves_each_order_its_record() {
    let two = two().await;
    two.give(two.gone, "agent", &[X]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));
    two.give(two.kept, "agent", &[X, Y]).await;

    let (apart, _) = two.unmerge(1).await;

    assert_eq!(two.list(apart).await, of("agent", &[X]));
    assert_eq!(two.list(two.kept).await, of("agent", &[Y]));
}

#[tokio::test]
async fn a_write_that_fails_leaves_both_purchases_as_they_were() {
    for write in WRITES {
        let two = two().await;
        // The agent's Y goes, and the person's row notes its record.
        two.give(two.kept, "person", &[X]).await;
        two.give(two.gone, "agent", &[Y]).await;
        let before = transactions(&two.world, two.links[0].account.id).await;
        let events = transaction_audit(&two.world).await.len();
        fail_at(&two.world.server, write).await;

        let (ledger, alice) = (&two.world.ledger, &two.world.alice);
        let merged = ledger.merge(alice, two.kept, two.gone, false).await;

        assert!(merged.is_err(), "{write}");
        let after = transactions(&two.world, two.links[0].account.id).await;
        assert!(after == before, "{write}: a purchase changed");
        assert_eq!(two.list(two.kept).await, of("person", &[X]), "{write}");
        assert_eq!(two.list(two.gone).await, of("agent", &[Y]), "{write}");
        let said = transaction_audit(&two.world).await.len();
        assert_eq!(said, events, "{write}: the audit log");
    }
}

#[tokio::test]
async fn an_un_merge_that_fails_leaves_the_orders_where_they_were() {
    let two = two().await;
    two.give(two.gone, "agent", &[X]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));
    fail_at(&two.world.server, "update").await;
    let kept = get(&two.world, two.kept).await;
    let mut sources = kept.sources.iter();
    let connection = two.links[1].connection;
    let source = sources.find(|one| one.connection == connection).unwrap();

    let (ledger, alice) = (&two.world.ledger, &two.world.alice);
    let done = ledger.unmerge(alice, kept.id, source.id, None).await;

    assert!(done.is_err());
    assert!(get(&two.world, two.kept).await == kept, "it changed");
    assert_eq!(two.list(two.kept).await, of("agent", &[X]));
}

/// The answer of the API says where orders stayed, `null` when they went along or there are none,
/// and a retry with the same key says the same.
#[tokio::test]
async fn the_answer_to_an_un_merge_says_where_orders_stayed() {
    // What came with the record, what a person gave since the merge, and whether it is said.
    for (came, since, said_to_stay) in [
        (&[X][..], Some(&[X][..]), true),
        (&[X], None, false),
        (&[], None, false),
        (&[X], Some(&[]), false),
    ] {
        let given_since = since.is_some();
        let two = two().await;
        if !came.is_empty() {
            two.give(two.gone, "agent", came).await;
        }
        assert!(is(&two.merge("agent", false).await, MERGED));
        if let Some(orders) = since {
            two.give(two.kept, "person", orders).await;
        }
        let kept = get(&two.world, two.kept).await;
        let mut sources = kept.sources.iter();
        let connection = two.links[1].connection;
        let source = sources.find(|one| one.connection == connection).unwrap().id;

        let expected = if said_to_stay {
            json!(two.kept)
        } else {
            json!(null)
        };
        for time in ["first", "again"] {
            let done = super::unmerge(&two.world, two.kept, source, Some("apart")).await;
            let (status, answer) = done;
            assert_eq!(status, StatusCode::CREATED, "{time}");
            let said = answer.get("orders_stayed_on");
            assert_eq!(said, Some(&expected), "{time}, given since: {given_since}");
            assert_eq!(answer["sources"][0]["id"], json!(source), "{time}");
        }
    }
}

#[tokio::test]
async fn deleting_a_purchase_takes_its_orders_but_an_agent_leaves_a_persons() {
    let two = two().await;
    let spare = account(&two.world, "Wallet").await;
    let agent = Actor {
        via: Via::Agent {
            token: two.world.write_id,
            scope: Scope::Write,
            areas: unlimited_areas(Scope::Write),
        },
        ..two.world.alice
    };
    let ledger = &two.world.ledger;
    for (whose, orders, named) in [
        ("agent", &[X, PATH][..], None),
        ("person", &[X][..], Some(X)),
        ("person", &[][..], Some("none")),
    ] {
        let id = enter(&two.world, &spare, 2, -500).await;
        two.give(id, whose, orders).await;
        let deleted = ledger.delete_transaction(&agent, id).await;
        if let Some(named) = named {
            let refused = matches!(deleted, Err(LedgerError::Conflict(..)));
            assert!(refused, "{named}: an agent deleted it");
            assert_eq!(two.list(id).await, of("person", orders));
            let done = ledger.delete_transaction(&two.world.alice, id).await;
            done.unwrap();
            let (went, _) = two.said(id, "transaction.delete", "orders").await;
            assert_eq!(went, named);
        } else {
            deleted.unwrap();
            let (went, _) = two.said(id, "transaction.delete", "orders").await;
            assert!(went.starts_with(X), "the audit log doesn't name it");
        }
        assert_eq!(two.list(id).await, None, "its orders are left behind");
    }
}

/// A token never reads the path of an unchecked address, and the audit log is read by tokens.
#[tokio::test]
async fn no_audit_entry_holds_the_path_of_an_unchecked_address() {
    let two = two().await;
    two.give(two.gone, "agent", &[PATH]).await;
    assert!(is(&two.merge("agent", false).await, MERGED));
    let (apart, _) = two.unmerge(1).await;
    assert_eq!(two.list(apart).await, of("agent", &[PATH]));

    let mut named = 0;
    for event in transaction_audit(&two.world).await {
        let text = serde_json::to_string(&event.changes).unwrap();
        assert!(!text.contains("private-path"), "{}", event.action);
        named += usize::from(text.contains("shop.example"));
    }
    assert!(named >= 4, "the site is named where it left and came");
}

/// Agreeing to discard what a person said is about what they said when it was read. A merge that
/// gives up no person's list asks for no revision, as before there were orders.
#[tokio::test]
async fn a_persons_list_is_discarded_only_at_both_revisions_as_they_are() {
    for gone in [&[Y][..], &[X], &[]] {
        let two = two().await;
        two.give(two.kept, "person", &[X, Z]).await;
        two.give(two.gone, "person", &[Y, Z]).await;
        let alice = &two.world.alice;
        let old = two.seen(alice, two.gone).await.revision;
        two.give(two.gone, "person", gone).await;
        let target = Some(two.seen(alice, two.kept).await.revision);
        let duplicate = Some(two.seen(alice, two.gone).await.revision);
        let read = |target: &Option<_>, duplicate: &Option<_>| MergedRevisions {
            target: target.clone(),
            duplicate: duplicate.clone(),
        };
        for unread in [
            read(&None, &None),
            read(&target, &None),
            read(&None, &duplicate),
        ] {
            let refused = two.merge_as_read(true, &unread).await;
            assert!(matches!(refused, Err(LedgerError::Invalid(_))), "unread");
        }
        let refused = two.merge_as_read(true, &read(&target, &Some(old))).await;
        let stale = matches!(
            refused,
            Err(LedgerError::ChangedSince(Stale::Transaction(id))) if id == two.gone
        );
        assert!(stale, "changed since");
        assert_eq!(two.list(two.gone).await, of("person", gone));
        let merged = two.merge_as_read(true, &read(&target, &duplicate)).await;
        merged.unwrap();
        assert_eq!(two.list(two.kept).await, of("person", &[X, Z]));
    }
    for (kept, gone) in [("person", "agent"), ("agent", "person"), ("agent", "agent")] {
        let two = two().await;
        two.give(two.kept, kept, &[X]).await;
        two.give(two.gone, gone, &[Y]).await;
        let merged = two.merge_as_read(true, &MergedRevisions::default()).await;
        assert!(merged.is_ok(), "{kept} and {gone}");
    }
}

/// The one gone was decided last by an agent that only took an order out of it. That goes where the
/// orders go, and comes back with their record.
#[tokio::test]
async fn who_decided_a_list_last_goes_through_a_merge_and_back() {
    let two = two().await;
    let server = &two.world.server;
    let new = NewToken {
        name: TokenName::parse("other").unwrap(),
        scope: Scope::Write,
        lifetime: None,
        grants: Vec::new(),
        areas: unlimited_areas(Scope::Write),
    };
    let checked = Check::AssumedForTests;
    let made = server.agent_tokens.create(&two.world.alice, checked, new);
    let other = made.await.unwrap().0.id;
    let minute = || server.clock.advance(SignedDuration::from_mins(1));
    two.give(two.gone, "agent", &[X, Y]).await;
    minute();
    two.give(two.kept, "agent", &[Z]).await;
    minute();
    give(server, two.gone, &[X], agent(two.world.alice.member, other)).await;
    let by = async |id| {
        let by = two.seen(&two.world.alice, id).await.orders_by.unwrap();
        (by.agent, by.at)
    };
    let (kepts, gones) = (by(two.kept).await, by(two.gone).await);
    assert_eq!(gones.0, Some(other));

    assert!(is(&two.merge("agent", false).await, MERGED));
    assert_eq!(two.list(two.kept).await, of("agent", &[X, Z]));
    assert_eq!(by(two.kept).await, gones, "the last of the two");

    let (apart, _) = two.unmerge(1).await;
    assert_eq!(two.list(apart).await, of("agent", &[X]));
    assert_eq!(by(apart).await, gones, "the one moved out");
    assert_eq!(by(two.kept).await, kepts, "the one kept");
}

/// Each purchase gave the address a mark of its own, and an agent may have read either.
#[tokio::test]
async fn an_address_two_purchases_had_is_kept_by_either_mark() {
    let two = two().await;
    let agent = Actor {
        via: Via::Agent {
            token: two.world.write_id,
            scope: Scope::Write,
            areas: unlimited_areas(Scope::Write),
        },
        ..two.world.alice
    };
    let mut texts = Vec::new();
    for id in [two.kept, two.gone] {
        two.give(id, "agent", &[PATH]).await;
        texts.push(two.seen(&agent, id).await.orders[0].order.clone());
    }
    assert!(texts[0] != texts[1], "one mark for both");
    assert!(is(&two.merge("agent", false).await, MERGED));
    for text in &texts {
        let revision = two.seen(&agent, two.kept).await.revision;
        let patch = json!({"expected_revision": revision, "orders": [text]});
        let patch = serde_json::from_value(patch).unwrap();
        let done = two.world.ledger.update_transaction(&agent, two.kept, patch);
        assert_eq!(done.await.unwrap().orders.len(), 1, "shown once");
        assert_eq!(two.list(two.kept).await, of("agent", &[PATH]));
    }
}

/// What a token may set is refused by the store too, whatever calls it.
#[tokio::test]
async fn an_agent_cannot_replace_what_a_person_decided() {
    for decided in [&[X][..], &[]] {
        let two = two().await;
        two.give(two.kept, "person", decided).await;
        for orders in [&[Y][..], &[]] {
            let by = two.by("agent");
            let given = try_give(&two.world.server, two.kept, orders, by).await;
            assert!(given.is_err());
        }
        assert_eq!(two.list(two.kept).await, of("person", decided));
    }
}

#[tokio::test]
async fn an_answer_to_a_merge_names_no_order() {
    let two = two().await;
    two.give(two.kept, "person", &[X]).await;
    two.give(two.gone, "person", &[Y]).await;
    let body = json!({ "duplicate": two.gone });
    let (status, answer) = merge(&two.world, two.kept, body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let answer = answer.to_string();
    assert!(!answer.contains("shop.example"), "a refusal names an order");
}
