//! An answer is of one moment, and a page finds each purchase once (order links design §4 and §5).

use std::num::NonZeroUsize;

use coffer_domain::identity::{Actor, Scope, Via};
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::ledger::transactions::MAX_OTHERS;
use coffer_server::testkit::{hold_after_statements, unlimited_areas};
use serde_json::{Value, json};
use tracing::Instrument as _;

use super::super::{X, Y};
use super::{World, new_token, query, uri, world};
use coffer_domain::ids::TransactionId;

/// How a person reads a purchase.
#[derive(Debug, Clone, Copy)]
enum Read {
    Alone,
    Listed,
    /// By the number of its order.
    Found,
}

async fn read(world: &World, id: TransactionId, how: Read) -> Option<Value> {
    let text = match how {
        Read::Alone => return Some(world.seen(id).await),
        Read::Listed => None,
        Read::Found => Some("X-0001".to_owned()),
    };
    let mut asked = query();
    asked.text = text;
    let page = world.ledger.list_transactions(&world.alice, asked).await;
    let first = page.unwrap().items.into_iter().next()?;
    Some(serde_json::to_value(first).unwrap())
}

/// Gives `id` this order and the same text as its notes, in one change.
async fn change(world: &World, id: TransactionId, order: &str) {
    let revision = world.read(id).await["revision"].clone();
    let patch = json!({"expected_revision": revision, "orders": [order], "notes": order});
    let (status, _) = world.api("PATCH", &uri(id), Some(patch)).await;
    assert_eq!(status, 200);
}

/// The purchase changes after each statement of a read in turn: the answer, its revision included,
/// is the purchase of before or of after, never one with the orders of the other.
#[tokio::test]
async fn a_purchase_is_read_with_the_orders_it_had_then() {
    for how in [Read::Alone, Read::Listed, Read::Found] {
        let world = world().await;
        let id = world.purchase().await;
        let mut changed = 0;
        loop {
            change(&world, id, X).await;
            let before = world.seen(id).await;
            let span = tracing::info_span!("held");
            let at = NonZeroUsize::new(changed + 1).unwrap();
            let hold = hold_after_statements(&span, at);
            let reading = read(&world, id, how).instrument(span.clone());
            tokio::pin!(reading);
            tokio::select! {
                biased;
                () = hold.reached() => {}
                _ = &mut reading => break,
            }
            change(&world, id, Y).await;
            let after = world.seen(id).await;
            drop(hold);
            let answer = reading.await;
            let one_moment = match (&answer, how) {
                (None, Read::Found) => true,
                (Some(answer), Read::Found) => *answer == before,
                (Some(answer), _) => *answer == before || *answer == after,
                (None, _) => false,
            };
            assert!(one_moment, "{how:?}, changed after {at} statements");
            changed += 1;
        }
        assert!(
            changed > 2,
            "{how:?}: nothing was changed between two reads"
        );
    }
}

/// The other purchases with an order are those of accounts the reader reads, and their count says
/// nothing of the rest.
#[tokio::test]
async fn the_others_with_an_order_leave_out_a_hidden_account() {
    let mut world = world().await;
    let (here, beside) = (world.purchase().await, world.purchase().await);
    let own = world.account.parse().unwrap();
    let hidden = json!({"name": "Hidden", "kind": "checking", "currency": "USD"});
    let (_, hidden) = world.api("POST", "/api/v1/accounts", Some(hidden)).await;
    hidden["id"]
        .as_str()
        .unwrap()
        .clone_into(&mut world.account);
    let mut unseen = Vec::new();
    for _ in 0..=MAX_OTHERS {
        unseen.push(world.purchase().await);
    }
    for id in unseen.iter().chain([&here, &beside]) {
        assert_eq!(world.send(*id, &[X]).await.0, 200);
    }
    let grant = TokenGrant {
        target: GrantTarget::Account(own),
        level: AccountLevel::Transactions,
    };
    let (token, _) = new_token(&world.server, &world.alice, vec![grant]).await;
    let agent = Actor {
        via: Via::Agent {
            token,
            scope: Scope::Write,
            areas: unlimited_areas(Scope::Write),
        },
        ..world.alice
    };
    for (reader, seen, more) in [(&agent, 1, false), (&world.alice, MAX_OTHERS, true)] {
        let read = world.ledger.get_transaction(reader, here).await.unwrap();
        let others = world
            .ledger
            .others_with_orders(reader, &read)
            .await
            .unwrap();
        assert_eq!((others.items.len(), others.more), (seen, more));
        if reader.member == agent.member && seen == 1 {
            assert_eq!(others.items[0].transaction.id, beside);
        }
    }
}

/// One purchase with two orders that match is one result, on one page and in the count.
#[tokio::test]
async fn a_search_finds_a_purchase_once_however_many_of_its_orders_match() {
    let world = world().await;
    let (two, one) = (world.purchase().await, world.purchase().await);
    world.purchase().await;
    assert_eq!(world.send(two, &[X, Y]).await.0, 200);
    assert_eq!(world.send(one, &[X]).await.0, 200);
    let mut found = Vec::new();
    let mut after = String::new();
    loop {
        let uri = format!("/api/v1/transactions?q=shop.example&limit=1{after}");
        let (status, page) = world.api("GET", &uri, None).await;
        assert_eq!(status, 200);
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "one a page");
        found.push(items[0]["id"].clone());
        let Some(next) = page["next"].as_str() else {
            break;
        };
        assert!(found.len() < 3, "it never ends");
        after = format!("&after={next}");
    }
    found.sort_by_key(Value::to_string);
    let mut both = [json!(two), json!(one)];
    both.sort_by_key(Value::to_string);
    assert_eq!(found, both);
    let every = query();
    let filter = coffer_store::TransactionFilter {
        scope: coffer_domain::policy::AccountScope::All,
        accounts: every.accounts,
        from: every.from,
        to: every.to,
        review: every.review,
        assignee: every.assignee,
        categories: every.categories,
        uncategorized: every.uncategorized,
        unmatched_transfer: every.unmatched_transfer,
        rule: every.rule,
        pending: every.pending,
        flag: every.flag,
        min_minor: every.min_minor,
        max_minor: every.max_minor,
        text: Some("shop.example".to_owned()),
    };
    let counted = world.server.store.count_transactions(&filter).await;
    assert_eq!(counted.unwrap(), 2);
}

/// Twenty other purchases are named, the latest first, however many orders each shares, and more
/// are said only when there are.
#[tokio::test]
async fn the_cap_on_the_others_counts_purchases_not_shared_orders() {
    let shared: Vec<String> = (0..10).map(|n| format!("shop.example:N-{n:04}")).collect();
    let shared: Vec<&str> = shared.iter().map(String::as_str).collect();
    for (others, named, more) in [(3, 3, false), (MAX_OTHERS + 1, MAX_OTHERS, true)] {
        let world = world().await;
        let here = world.purchase().await;
        let older = json!({"account": world.account, "posted_on": "2026-10-01",
                           "minor_units": -500, "description": "EARLIER PURCHASE"});
        let (status, older) = world.api("POST", "/api/v1/transactions", Some(older)).await;
        assert_eq!(status, 201);
        let older: TransactionId = older["id"].as_str().unwrap().parse().unwrap();
        let mut all = vec![here, older];
        for _ in 1..others {
            all.push(world.purchase().await);
        }
        for id in &all {
            assert_eq!(world.send(*id, &shared).await.0, 200);
        }
        let read = world.ledger.get_transaction(&world.alice, here).await;
        let read = read.unwrap();
        let found = world.ledger.others_with_orders(&world.alice, &read).await;
        let found = found.unwrap();
        let mut ids: Vec<_> = found.items.iter().map(|one| one.transaction.id).collect();
        assert_eq!(ids.last() == Some(&older), !more, "{others}: the oldest");
        ids.sort_by_key(ToString::to_string);
        ids.dedup();
        assert_eq!(
            (found.items.len(), ids.len(), found.more),
            (named, named, more),
            "{others} others: listed, distinct, more"
        );
    }
}
