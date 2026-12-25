//! Who bought (buyers design §2 to §4): what links and holders make the `assignee` filter answer,
//! that they change nothing stored, and how rules, merges and syncs meet them.

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use coffer_domain::buyers::{BuyerIs, BuyerScope};
use coffer_domain::identity::Scope;
use coffer_domain::ids::{AccountId, MemberId, TransactionId};
use coffer_domain::policy::DenyReason;
use coffer_domain::transactions::Buyer;
use coffer_server::ledger::LedgerError;
use coffer_server::ledger::buyers::HeldFrom;
use coffer_server::sync::apply::NormalizedTransaction;
use coffer_store::{StoreError, TransactionRecord};
use jiff::civil::{Date, date};
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};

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

/// `person` as a purchase is served with it.
fn shown(member: Option<MemberId>, from: &str) -> Value {
    json!({"member": member, "from": from})
}

impl World {
    /// Edits the assignee of `id`, alone or in a batch, and answers the purchase.
    async fn say(&self, id: TransactionId, assignee: &Value, batch: bool) -> Value {
        if !batch {
            return self
                .patch_transaction(id, json!({"assignee": assignee}))
                .await;
        }
        let body = json!({"operations": [{"id": id, "patch": {"assignee": assignee}}]});
        let uri = "/api/v1/transactions/batch";
        let (status, answer) = self.call(Method::POST, uri, &self.write, Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        answer["items"][0].clone()
    }

    async fn stores_nobodys_choice(&self, id: TransactionId, case: &str) {
        let stored = self.stored(id).await;
        assert!(
            stored.assignee.is_none() && stored.assigned.is_none(),
            "{case}: the stored assignee changed"
        );
    }
}

#[tokio::test]
async fn an_edit_says_a_member_nobody_or_automatic() {
    for batch in [false, true] {
        let world = world().await;
        let (ada, bea) = (world.alice.member, world.second_member().await);
        let card = world.account("Card").await;
        let feed = world.feed(&card).await;
        world.hold(card.id, &[ada], HeldFrom::TheStart).await;
        let id = world.purchase(&feed, "one", NOW, None).await;
        let set = |before: bool, after: bool| json!({"before": before, "after": after});
        let to = |before: Option<MemberId>, after: Option<MemberId>| json!({"before": before, "after": after});
        let automatic = json!("automatic");
        let mut written = 0;
        for (case, sent, stored, person, audited) in [
            (
                "automatic, with nothing said",
                &automatic,
                None,
                shown(Some(ada), "holder"),
                None,
            ),
            (
                "nobody, where nothing was said",
                &Value::Null,
                None,
                shown(None, "set"),
                Some(json!({"assignee_set": set(false, true)})),
            ),
            ("nobody again", &Value::Null, None, shown(None, "set"), None),
            (
                "automatic after nobody",
                &automatic,
                None,
                shown(Some(ada), "holder"),
                Some(json!({"assignee_set": set(true, false)})),
            ),
            (
                "the member shown already",
                &json!(ada),
                Some(ada),
                shown(Some(ada), "set"),
                Some(json!({"assignee": to(None, Some(ada))})),
            ),
            (
                "the same again",
                &json!(ada),
                Some(ada),
                shown(Some(ada), "set"),
                None,
            ),
            (
                "another member",
                &json!(bea),
                Some(bea),
                shown(Some(bea), "set"),
                Some(json!({"assignee": to(Some(ada), Some(bea))})),
            ),
            (
                "automatic after a member",
                &automatic,
                None,
                shown(Some(ada), "holder"),
                Some(json!({"assignee": to(Some(bea), None), "assignee_set": set(true, false)})),
            ),
        ] {
            let answer = world.say(id, sent, batch).await;
            assert!(answer["person"] == person, "{case}: the person shown");
            assert!(answer["assignee"] == json!(stored), "{case}: the assignee");
            let someones = answer["assigned_by"] != Value::Null;
            assert_eq!(someones, person["from"] == "set", "{case}: who said it");
            let events = world.events("transaction.update").await;
            written += usize::from(audited.is_some());
            assert_eq!(events.len(), written, "{case}: how much was written");
            if let Some(audited) = audited {
                let changes = serde_json::to_value(&events[written - 1].changes).unwrap();
                assert!(changes == audited, "{case}: what is audited");
            }
        }

        // Set where the holder gave her, Ada stays whoever holds the card later.
        world.say(id, &json!(ada), batch).await;
        world.hold(card.id, &[bea], HeldFrom::TheStart).await;
        let read = world.read_transaction(id).await;
        assert!(read["person"] == shown(Some(ada), "set"), "a later holder");
    }
    let world = world().await;
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    let id = world.purchase(&feed, "one", NOW, None).await;
    let uri = format!("/api/v1/transactions/{id}");
    let wrong = Some(json!({"assignee": "Automatic, please"}));
    let (status, refused) = world.call(Method::PATCH, &uri, &world.write, wrong).await;
    assert!(status.is_client_error());
    let refused = refused.to_string();
    assert!(refused.contains("`automatic`") && !refused.contains("please"));
}

#[tokio::test]
async fn an_answer_stays_whatever_rules_buyers_and_holders_say() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    let nobody = world.purchase(&feed, "nobody", NOW, Some("BEA B")).await;
    world.say(nobody, &Value::Null, false).await;
    let rule = world
        .rule(json!({"match_kind": "contains", "pattern": "shop", "assignee": ada}))
        .await;
    world.run(&rule).await;
    world.hold(card.id, &[bea], HeldFrom::TheStart).await;
    let is_bea = Some(BuyerIs::Member(bea));
    world.link(BuyerScope::Household, "BEA B", is_bea).await;
    let read = world.read_transaction(nobody).await;
    assert!(read["person"] == shown(None, "set"), "nobody stays");

    // `automatic` leaves a rule's guess, and choosing the member it guessed makes her set.
    let guessed = world.purchase(&feed, "guessed", NOW, None).await;
    let automatic = json!("automatic");
    let left = world.say(guessed, &automatic, false).await;
    assert!(left["person"] == shown(Some(ada), "rule"), "a guess stays");
    let chosen = world.say(guessed, &json!(ada), false).await;
    assert!(chosen["person"] == shown(Some(ada), "set"), "chosen");
    assert!(chosen["assigned_by"]["rule"].is_null());
    // Forgotten, it is open: the rule fills it when next run, not before.
    let open = world.say(guessed, &automatic, false).await;
    assert!(open["person"] == shown(Some(bea), "holder"), "open");
    world.run(&rule).await;
    let filled = world.read_transaction(guessed).await;
    assert!(filled["person"] == shown(Some(ada), "rule"), "filled again");
}

#[tokio::test]
async fn a_limited_token_reads_the_person_of_its_purchases_and_nothing_of_the_rest() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let card = world.account("Card").await;
    let quiet = world.account("Quiet").await;
    let feed = world.feed(&card).await;
    let named = world.purchase(&feed, "named", NOW, Some("BEA B")).await;
    let unnamed = world.purchase(&feed, "unnamed", NOW, None).await;
    let target = coffer_domain::policy::GrantTarget::Account(card.id);
    let level = coffer_domain::policy::AccountLevel::Transactions;
    let grants = vec![coffer_domain::policy::TokenGrant { target, level }];
    let narrow = world.token(Scope::Read, grants).await;
    let read = async |id: TransactionId| {
        let uri = format!("/api/v1/transactions/{id}");
        let (status, view) = world.call(Method::GET, &uri, &narrow, None).await;
        assert_eq!(status, StatusCode::OK);
        view
    };
    let (first_named, first_unnamed) = (read(named).await, read(unnamed).await);
    let nothing = json!({"member": null, "from": null});
    assert!(first_named["person"] == nothing && first_unnamed["person"] == nothing);

    let is_bea = Some(BuyerIs::Member(bea));
    let on_quiet = BuyerScope::Account(quiet.id);
    world.link(on_quiet, "BEA B", is_bea).await;
    world.hold(quiet.id, &[ada], HeldFrom::TheStart).await;
    let same = read(named).await == first_named && read(unnamed).await == first_unnamed;
    assert!(same, "an account it can't read tells it nothing");

    world.link(BuyerScope::Household, "BEA B", is_bea).await;
    let linked = read(named).await;
    assert!(linked["person"] == shown(Some(bea), "buyer"), "linked");
    let moved = linked["revision"] != first_named["revision"];
    assert!(moved, "a link moves the revision");
    for field in ["assignee", "assigned_by", "updated_at"] {
        assert!(linked[field] == first_named[field], "{field} moved");
    }
    let whole = world.read_transaction(named).await;
    assert!(whole["person"] == linked["person"], "as an unlimited token");
    assert!(
        read(unnamed).await == first_unnamed,
        "another purchase moved"
    );
    let stale = json!({"notes": "x", "expected_revision": first_named["revision"]});
    let uri = format!("/api/v1/transactions/{named}");
    let (status, _) = world
        .call(Method::PATCH, &uri, &world.write, Some(stale))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let compact = "/api/v1/transactions?view=compact";
    let (_, page) = world.call(Method::GET, compact, &narrow, None).await;
    let items = page["items"].as_array().unwrap();
    let item = |id: TransactionId| items.iter().find(|item| item["id"] == json!(id)).unwrap();
    assert!(item(named)["person"] == linked["person"], "compact");
    assert!(
        item(named)["revision"] == linked["revision"],
        "one revision"
    );
    assert!(item(unnamed).get("person").is_none(), "nothing says who");
    world.hold(card.id, &[ada], HeldFrom::TheStart).await;
    let held = read(unnamed).await;
    assert!(held["person"] == shown(Some(ada), "holder"), "held");
    let moved = held["revision"] != first_unnamed["revision"];
    assert!(moved, "a holder moves the revision");
}

#[tokio::test]
async fn an_unbound_account_bound_again_and_a_corrected_buyer_store_no_choice() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    world.hold(card.id, &[ada], HeldFrom::TheStart).await;
    let is_bea = Some(BuyerIs::Member(bea));
    world.link(BuyerScope::Household, "BEA B", is_bea).await;
    let unnamed = world.purchase(&feed, "unnamed", NOW, None).await;
    let named = world.purchase(&feed, "named", NOW, Some("BEA B")).await;
    let noted = world.purchase(&feed, "noted", NOW, Some("BEA B")).await;
    world
        .patch_transaction(noted, json!({"notes": "mine"}))
        .await;

    let syncs = world.server.app_state().sync;
    let own = feed.provider_account.id;
    let unbound = syncs.unbind(&world.alice, own, card.id).await.unwrap();
    assert_eq!(unbound.transactions_deleted, 2, "nobody worked on those");
    for gone in [unnamed, named] {
        let gone = world.server.store.get_transaction(gone).await;
        assert!(matches!(gone, Err(StoreError::NotFound)));
    }
    world.stores_nobodys_choice(noted, "unbound").await;
    syncs.bind(&world.alice, own, card.id).await.unwrap();
    for (record, person) in [
        ("unnamed", shown(Some(ada), "holder")),
        ("named", shown(Some(bea), "buyer")),
        ("noted", shown(Some(bea), "buyer")),
    ] {
        let id = world.holding(&feed, record).await;
        let read = world.read_transaction(id).await;
        assert!(read["person"] == person, "{record}: bound again");
        world.stores_nobodys_choice(id, record).await;
    }

    let id = world.holding(&feed, "named").await;
    for (case, buyer, person) in [
        ("a name nobody linked", Some("CLEO"), Value::Null),
        ("no name", None, shown(Some(ada), "holder")),
        ("the linked name", Some("BEA B"), shown(Some(bea), "buyer")),
    ] {
        let person = match person {
            Value::Null => json!({"member": null, "from": null}),
            person => person,
        };
        world.sync(&feed, vec![bought("named", NOW, buyer)]).await;
        assert!(world.holding(&feed, "named").await == id, "{case}");
        let read = world.read_transaction(id).await;
        assert!(read["person"] == person, "{case}: the person shown");
        world.stores_nobodys_choice(id, case).await;
        let events = world.events("transaction.imported_update").await;
        let changes = events.last().unwrap().changes.iter();
        let fields: Vec<&str> = changes.map(|(field, _)| field).collect();
        assert_eq!(fields, ["buyer"], "{case}");
    }
}

#[tokio::test]
async fn merged_purchases_show_the_kept_ones_buyer_and_each_its_own_again() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let card = world.account("Card").await;
    let feed = world.feed(&card).await;
    world.hold(card.id, &[ada], HeldFrom::TheStart).await;
    let account = BuyerScope::Account(card.id);
    let is_bea = Some(BuyerIs::Member(bea));
    world.link(account, "BEA B", is_bea).await;
    world.link(account, "CLEO", Some(BuyerIs::NotAMember)).await;
    let kept = world.purchase(&feed, "kept", NOW, Some("BEA B")).await;
    // A hold, since two posted records of one bank are two purchases.
    let copy = NormalizedTransaction {
        pending: true,
        ..bought("copy", date(2026, 10, 14), Some("CLEO"))
    };
    world.sync(&feed, vec![copy]).await;
    let copy = world.holding(&feed, "copy").await;
    let (by_bea, by_cleo) = (shown(Some(bea), "buyer"), shown(None, "buyer"));
    let read = world.read_transaction(copy).await;
    assert!(read["person"] == by_cleo, "the copy's own");

    let ledger = &world.ledger;
    let merged = ledger.merge(&world.alice, kept, copy, false).await;
    merged.unwrap();
    assert!(
        world.read_transaction(kept).await["person"] == by_bea,
        "merged"
    );
    world.stores_nobodys_choice(kept, "merged").await;
    let sources = world.stored(kept).await.sources;
    let source = sources.iter().find(|one| one.provider_txn_id == "copy");
    let source = source.unwrap().id;
    let apart = ledger.unmerge(&world.alice, kept, source, None).await;
    for (case, id, person) in [
        ("the one kept", kept, by_bea),
        ("the one apart", apart.unwrap().id, by_cleo),
    ] {
        assert!(
            world.read_transaction(id).await["person"] == person,
            "{case}"
        );
        world.stores_nobodys_choice(id, case).await;
    }
}

#[tokio::test]
async fn spending_by_person_has_a_line_for_each_member_and_each_name_that_is_none() {
    let world = world().await;
    let (ada, bea) = (world.alice.member, world.second_member().await);
    let food = world.category("Food").await;
    let (card, other) = (world.account("Card").await, world.account("Other").await);
    let (feed, other_feed) = (world.feed(&card).await, world.feed(&other).await);
    world.hold(card.id, &[ada], HeldFrom::TheStart).await;
    let is_bea = Some(BuyerIs::Member(bea));
    world.link(BuyerScope::Household, "BEA B", is_bea).await;
    let not_one = Some(BuyerIs::NotAMember);
    for account in [card.id, other.id] {
        world
            .link(BuyerScope::Account(account), "Cleo", not_one)
            .await;
    }
    for (feed, id, buyer, amount_minor) in [
        (&feed, "held", None, -100),
        (&feed, "bea", Some("BEA B"), -200),
        (&feed, "cleo", Some("CLEO"), -400),
        (&feed, "unknown", Some("DAN"), -800),
        (&other_feed, "bea too", Some("bea b"), -1_600),
        (&other_feed, "another cleo", Some("CLEO"), -3_200),
    ] {
        let one = NormalizedTransaction {
            amount_minor,
            amount_raw: amount_minor.to_string(),
            ..bought(id, NOW, buyer)
        };
        world.sync(feed, vec![one]).await;
        let id = world.holding(feed, id).await;
        let splits = json!([{"category": food, "minor_units": amount_minor}]);
        world.patch_transaction(id, json!({"splits": splits})).await;
    }

    let nobody = Value::Null;
    let (a, b) = (json!(ada), json!(bea));
    for (filter, expected) in [
        (
            String::new(),
            vec![
                (json!("Cleo"), None, true, 3_200),
                (json!("Bob"), Some(&b), false, 1_800),
                (nobody.clone(), Some(&nobody), false, 800),
                (json!("Cleo"), None, true, 400),
                (json!("Alice"), Some(&a), false, 100),
            ],
        ),
        (
            format!("&assignee={bea}"),
            vec![(json!("Bob"), Some(&b), false, 1_800)],
        ),
        (
            "&assignee=none".to_owned(),
            vec![
                (json!("Cleo"), None, true, 3_200),
                (nobody.clone(), Some(&nobody), false, 800),
                (json!("Cleo"), None, true, 400),
            ],
        ),
    ] {
        let period = "from=2026-10-01&to=2026-10-31&by=assignee";
        let uri = format!("/api/v1/reports/spending?{period}{filter}");
        let (status, report) = world.call(Method::GET, &uri, &world.write, None).await;
        assert_eq!(status, StatusCode::OK);
        let lines = report["currencies"][0]["spending"]["lines"].as_array();
        let lines = lines.unwrap();
        assert_eq!(lines.len(), expected.len(), "how many lines");
        for (line, (name, key, not_a_member, minor_units)) in lines.iter().zip(expected) {
            assert!(line["name"] == name, "a line's name");
            assert!(key.is_none_or(|key| line["key"] == *key), "a line's key");
            assert!(line["not_a_member"] == not_a_member, "whether a member");
            assert!(line["amount"]["minor_units"] == minor_units, "an amount");
        }
    }
}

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
    assert!(matches!(missing, Err(LedgerError::NotFound)));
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
    assert!(
        world.who(april, &everyone).await == Some(bea),
        "a disabled holder"
    );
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

    // One the rule filled, whose name was linked to Bea since.
    let hidden = world.purchase(&feed, "hidden", NOW, Some("CLEO")).await;
    world.link(BuyerScope::Household, "CLEO", is_bea).await;
    assert!(world.who(hidden, &everyone).await == Some(bea), "hidden");

    let undo = format!("/api/v1/rules/{rule}/undo");
    let (status, _) = world.call(Method::POST, &undo, &world.write, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(world.who(held, &everyone).await == Some(bea), "taken back");
    let undone = world.events("transaction.rule_undone").await;
    assert_eq!(undone.len(), 2);
    for one in undone {
        let changes = serde_json::to_value(&one.changes).unwrap();
        assert!(
            changes["assignee"] == json!({"before": ada.to_string(), "after": null}),
            "it audits what was stored, not the person shown"
        );
    }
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
        assert!(
            world.who(id, &[ada, bea]).await == Some(bea),
            "the holder again"
        );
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
