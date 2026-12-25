//! An answer is of one moment, and a page finds each purchase once (order links design §4 and §5).

use std::num::NonZeroUsize;

use coffer_server::testkit::hold_after_statements;
use serde_json::{Value, json};
use tracing::Instrument as _;

use super::super::{X, Y};
use super::{World, query, uri, world};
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
