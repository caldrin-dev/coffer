//! Who bought (buyers design §2 to §4): what links and holders make the `assignee` filter answer,
//! that they change nothing stored, and how rules, merges and syncs meet them.

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use coffer_domain::buyers::{BuyerIs, BuyerScope};
use coffer_domain::ids::{AccountId, MemberId, TransactionId};
use coffer_domain::policy::DenyReason;
use coffer_domain::transactions::Buyer;
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::buyers::HeldFrom;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::{StoreError, TransactionRecord};
use jiff::civil::{Date, date};
use secrecy::ExposeSecret as _;
use serde_json::json;

use super::{Feed, World, pending, record, world};

fn name(text: &str) -> Buyer {
    Buyer::parse(text).unwrap()
}

fn bought(id: &str, on: Date, buyer: Option<&str>) -> NormalizedTransaction {
    NormalizedTransaction {
        posted_on: on,
        buyer: buyer.map(name),
        ..record(id, -4_000, "SHOP")
    }
}

impl World {
    /// The purchase of `on` by `buyer`, arrived now.
    async fn purchase(
        &self,
        feed: &Feed,
        id: &str,
        on: Date,
        buyer: Option<&str>,
    ) -> TransactionId {
        self.sync(feed, vec![bought(id, on, buyer)]).await;
        self.holding(feed, id).await
    }

    async fn link(&self, scope: BuyerScope, text: &str, is: Option<BuyerIs>) {
        self.ledger
            .set_buyer(&self.alice, scope, &name(text), is)
            .await
            .unwrap();
    }

    async fn hold(&self, account: AccountId, members: &[MemberId], from: HeldFrom) {
        let members: BTreeSet<MemberId> = members.iter().copied().collect();
        self.ledger
            .set_holders(&self.alice, account, members, from)
            .await
            .unwrap();
    }

    /// Whether the listing narrowed to `assignee` has `id`.
    async fn listed(&self, assignee: &str, id: TransactionId) -> bool {
        let uri = format!("/api/v1/transactions?assignee={assignee}");
        let (status, page) = self.call(Method::GET, &uri, &self.write, None).await;
        assert_eq!(status, StatusCode::OK);
        let items = page["items"].as_array().unwrap();
        items.iter().any(|item| item["id"] == id.to_string())
    }

    /// Who the listing's filter says bought `id`, of `members` and nobody: exactly one.
    async fn who(&self, id: TransactionId, members: &[MemberId]) -> Option<MemberId> {
        let mut found = Vec::new();
        for member in members {
            if self.listed(&member.to_string(), id).await {
                found.push(Some(*member));
            }
        }
        if self.listed("none", id).await {
            found.push(None);
        }
        assert_eq!(found.len(), 1, "a purchase is by one member or by nobody");
        found[0]
    }
}

/// What is stored of a purchase, without who it is worked out to be by.
fn stored_part(record: TransactionRecord) -> TransactionRecord {
    TransactionRecord {
        person: coffer_domain::buyers::Person::default(),
        ..record
    }
}

const LAST_YEAR: Date = date(2025, 10, 10);
const NOW: Date = date(2026, 10, 10);

#[tokio::test]
async fn a_card_whose_only_holder_is_ada() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let everyone = [ada, bea];
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    world.hold(card.id, &[ada], HeldFrom::TheStart).await;
    let unnamed = world.purchase(&feed, "unnamed", NOW, None).await;
    let old = world.purchase(&feed, "old", LAST_YEAR, Some("BEA B")).await;
    let named = world.purchase(&feed, "named", NOW, Some("Bea  b")).await;
    assert!(
        world.who(unnamed, &everyone).await == Some(ada),
        "the holder"
    );
    assert!(
        world.who(named, &everyone).await.is_none(),
        "an unknown name"
    );

    let set = world.purchase(&feed, "set", NOW, Some("BEA B")).await;
    let to_ada = json!({"assignee": ada.to_string()});
    world.patch_transaction(set, to_ada).await;
    let nobody = world.purchase(&feed, "nobody", NOW, None).await;
    world
        .patch_transaction(nobody, json!({"assignee": bea.to_string()}))
        .await;
    world
        .patch_transaction(nobody, json!({"assignee": null}))
        .await;
    world
        .rule(json!({"match_kind": "contains", "pattern": "shop", "assignee": ada.to_string()}))
        .await;
    let ruled = world.purchase(&feed, "ruled", NOW, Some("BEA B")).await;
    assert!(world.who(ruled, &everyone).await == Some(ada), "a rule");
    let before = stored_part(world.stored(ruled).await);

    let is_bea = Some(BuyerIs::Member(bea));
    world.link(BuyerScope::Household, "Bea B", is_bea).await;

    for (case, id, expected) in [
        ("no name", unnamed, Some(ada)),
        ("a linked name", named, Some(bea)),
        ("last year's", old, Some(bea)),
        ("a rule's guess", ruled, Some(bea)),
        ("somebody's choice", set, Some(ada)),
        ("nobody chosen", nobody, None),
    ] {
        assert!(world.who(id, &everyone).await == expected, "{case}");
    }
    let after = stored_part(world.stored(ruled).await);
    assert!(after == before, "what is stored stays");
}

#[tokio::test]
async fn what_a_link_says_and_who_may_say_it() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let everyone = [ada, bea];
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    world.hold(card.id, &[ada], HeldFrom::TheStart).await;
    let id = world.purchase(&feed, "one", NOW, Some("CLEO")).await;
    let account = BuyerScope::Account(card.id);

    let is_ada = Some(BuyerIs::Member(ada));
    let is_bea = Some(BuyerIs::Member(bea));
    world.link(BuyerScope::Household, "cleo", is_bea).await;
    assert!(
        world.who(id, &everyone).await == Some(bea),
        "the household's"
    );
    world.link(account, "Cleo", is_ada).await;
    assert!(world.who(id, &everyone).await == Some(ada), "the account's");
    let not_one = Some(BuyerIs::NotAMember);
    world.link(account, "Cleo", not_one).await;
    assert!(world.who(id, &everyone).await.is_none(), "no member's");
    // The same again, in another spelling, writes nothing.
    world.link(account, "CLEO", not_one).await;
    assert_eq!(world.events("buyer.set").await.len(), 3);
    world.link(account, "CLEO", None).await;
    assert!(world.who(id, &everyone).await == Some(bea), "taken back");
    let events = world.events("buyer.set").await;
    assert_eq!(events.len(), 4);
    let taken_back = serde_json::to_value(&events[3].changes).unwrap();
    assert_eq!(
        taken_back["is"],
        json!({"before": "not_a_member", "after": null})
    );
    assert_eq!(taken_back["name"], json!({"before": "Cleo", "after": null}));

    let digits = world
        .ledger
        .set_buyer(&world.alice, BuyerScope::Household, &name("1234"), is_ada)
        .await;
    assert!(matches!(digits, Err(LedgerError::Invalid(_))));
    world.link(account, "1234", is_ada).await;

    let identity = &world.server.identity;
    identity.disable_member(&world.alice, bea).await.unwrap();
    assert!(world.who(id, &everyone).await == Some(bea), "a link stays");
    let to_disabled = world
        .ledger
        .set_buyer(&world.alice, account, &name("CLEO"), is_bea)
        .await;
    assert!(matches!(to_disabled, Err(LedgerError::Invalid(_))));

    // Even a token that may do everything.
    let bearer = world.write.expose_secret();
    let agent = world.server.agent_tokens.resolve(bearer).await.unwrap();
    let linked = world
        .ledger
        .set_buyer(&agent, account, &name("CLEO"), is_ada)
        .await;
    let held = world
        .ledger
        .set_holders(&agent, card.id, BTreeSet::from([ada]), HeldFrom::TheStart)
        .await;
    for refused in [linked.err(), held.err()] {
        assert!(matches!(
            refused,
            Some(LedgerError::Denied(denied)) if denied.reason == DenyReason::SessionRequired
        ));
    }
    let nowhere = BuyerScope::Account(AccountId::new());
    let missing = world
        .ledger
        .set_buyer(&world.alice, nowhere, &name("CLEO"), is_ada)
        .await;
    assert!(missing.is_err());
}

#[tokio::test]
async fn a_correction_replaces_the_history_and_a_handover_what_follows() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let everyone = [ada, bea];
    let march = HeldFrom::Day(date(2026, 3, 1));
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    let january = world
        .purchase(&feed, "january", date(2026, 1, 10), None)
        .await;
    // Made on the last day of February, posted after the handover.
    let eve = NormalizedTransaction {
        transacted_on: Some(date(2026, 2, 28)),
        ..bought("eve", date(2026, 3, 2), None)
    };
    world.sync(&feed, vec![eve]).await;
    let eve = world.holding(&feed, "eve").await;
    let april = world
        .purchase(&feed, "april", date(2026, 4, 10), None)
        .await;
    let before = stored_part(world.stored(april).await);

    for (case, first, members, from, old, new) in [
        (
            "a correction",
            Some(ada),
            vec![bea],
            HeldFrom::TheStart,
            Some(bea),
            Some(bea),
        ),
        (
            "a handover",
            Some(ada),
            vec![bea],
            march,
            Some(ada),
            Some(bea),
        ),
        (
            "Bea joins",
            Some(ada),
            vec![ada, bea],
            march,
            Some(ada),
            None,
        ),
        ("no one", Some(ada), vec![], march, Some(ada), None),
        ("none before", None, vec![bea], march, None, Some(bea)),
    ] {
        let first: Vec<MemberId> = first.into_iter().collect();
        world.hold(card.id, &first, HeldFrom::TheStart).await;
        world.hold(card.id, &members, from).await;
        for (day, id, expected) in [
            ("January", january, old),
            ("the eve", eve, old),
            ("April", april, new),
        ] {
            assert!(world.who(id, &everyone).await == expected, "{case}, {day}");
        }
    }
    let after = stored_part(world.stored(april).await);
    assert!(after == before, "what is stored stays");

    let events = world.events("account.holders").await;
    let last = serde_json::to_value(&events.last().unwrap().changes).unwrap();
    let periods: serde_json::Value =
        serde_json::from_str(last["holders"]["after"].as_str().unwrap()).unwrap();
    let expected = json!([
        {"from": null, "members": []},
        {"from": "2026-03-01", "members": [bea.to_string()]},
    ]);
    assert!(periods == expected, "the audited history");

    // Disabled, Bea stays the holder and may be named again, but takes no other account.
    let identity = &world.server.identity;
    identity.disable_member(&world.alice, bea).await.unwrap();
    assert!(world.who(april, &everyone).await == Some(bea));
    world.hold(card.id, &[ada, bea], march).await;
    let other = world.account("Other").await;
    let refused = world
        .ledger
        .set_holders(&world.alice, other.id, BTreeSet::from([bea]), march)
        .await;
    assert!(matches!(refused, Err(LedgerError::Invalid(_))));
}

#[tokio::test]
async fn a_rule_leaves_a_linked_buyer_alone_and_not_a_holder() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let everyone = [ada, bea];
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    world.hold(card.id, &[bea], HeldFrom::TheStart).await;
    let is_bea = Some(BuyerIs::Member(bea));
    world.link(BuyerScope::Household, "BEA B", is_bea).await;
    let linked = world.purchase(&feed, "linked", NOW, Some("BEA B")).await;
    let held = world.purchase(&feed, "held", NOW, None).await;
    let rule = world
        .rule(json!({"match_kind": "contains", "pattern": "shop", "assignee": ada.to_string()}))
        .await;

    let arrived = world.purchase(&feed, "arrived", NOW, Some("BEA B")).await;
    assert_eq!(world.stored(arrived).await.assignee, None, "on arrival");
    assert_eq!(world.dry_run(&rule).await["would_assign"], 1, "previewed");
    world.run(&rule).await;
    assert_eq!(world.stored(linked).await.assignee, None, "in a run");
    assert!(world.who(held, &everyone).await == Some(ada), "a holder's");

    let undo = format!("/api/v1/rules/{rule}/undo");
    let (status, _) = world.call(Method::POST, &undo, &world.write, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(world.who(held, &everyone).await == Some(bea), "taken back");
    let undone = world.events("transaction.rule_undone").await;
    assert_eq!(undone.len(), 1);
    let changes = serde_json::to_value(&undone[0].changes).unwrap();
    assert!(
        changes["assignee"] == json!({"before": ada.to_string(), "after": null}),
        "it audits what was stored"
    );
}

#[tokio::test]
async fn a_holder_is_nobodys_work_to_a_merge_an_un_merge_and_a_sync() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    world.hold(card.id, &[bea], HeldFrom::TheStart).await;
    let kept = world.purchase(&feed, "kept", NOW, None).await;
    // A hold, since two posted records of one bank are two purchases.
    let copy = NormalizedTransaction {
        pending: true,
        ..bought("copy", date(2026, 10, 14), None)
    };
    world.sync(&feed, vec![copy]).await;
    let copy = world.holding(&feed, "copy").await;

    // It asks nothing before dropping the copy: nobody set anything on it.
    world
        .ledger
        .merge(&world.alice, kept, copy, false)
        .await
        .unwrap();
    let merged = world.stored(kept).await;
    assert_eq!((merged.assignee, merged.assigned), (None, None));
    let source = merged
        .sources
        .iter()
        .find(|source| source.provider_txn_id == "copy");
    let source = source.unwrap().id;
    let apart = world
        .ledger
        .unmerge(&world.alice, kept, source, None)
        .await
        .unwrap();
    for id in [kept, apart.id] {
        assert_eq!(world.stored(id).await.assignee, None);
        assert!(world.who(id, &[ada, bea]).await == Some(bea));
    }

    // A hold the bank drops goes, as one with no holder does.
    let hold = pending("hold", -700, "CAFE");
    world.sync(&feed, vec![hold]).await;
    let hold = world.holding(&feed, "hold").await;
    world
        .sync_removing(&feed, Vec::new(), vec!["hold".to_owned()])
        .await;
    let gone = world.server.store.get_transaction(hold).await;
    assert!(matches!(gone, Err(StoreError::NotFound)));
}
