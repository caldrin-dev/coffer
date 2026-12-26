//! `null` where `clear.rs`'s walk over the fields of a change doesn't reach: inside each operation
//! of a batch, and in the requests where it clears nothing.

use std::collections::BTreeSet;

use axum::http::Method;
use serde_json::{Value, json};

use super::clear::{World, changes, clears, nullable, operation};
use super::document_json;

fn fields<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    names.map(str::to_owned).into()
}

#[tokio::test]
async fn null_in_a_batch_clears_what_the_document_says_and_nothing_else() {
    const PATCH: &str = "operations[].patch.";
    let document = document_json();
    let world = World::new().await;
    let one = changes(&world).await.pop().unwrap();
    let id = one.uri.rsplit('/').next().unwrap();
    let batch = operation(&document, "batchUpdateTransactions");
    let marked = clears(batch).unwrap();
    let mut wrong = Vec::new();
    for path in nullable(&document, batch) {
        let field = path.strip_prefix(PATCH).unwrap();
        // A list is sent whole, so nothing inside one is a change of its own.
        if field.contains(['.', '[']) {
            continue;
        }
        world
            .done(Method::PATCH, &one.uri, Some(one.set.clone()))
            .await;
        let before = world.done(Method::GET, &one.read, None).await;
        let body = json!({"operations": [{"id": id, "patch": {(field): null}}]});
        world
            .done(Method::POST, "transactions/batch", Some(body))
            .await;
        let after = world.done(Method::GET, &one.read, None).await;
        if (before != after) != marked.contains(&path) {
            wrong.push(path);
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// Each field, sent as `null`, does what leaving it out does, from the same history.
#[tokio::test]
async fn null_in_whose_an_account_is_is_the_same_as_leaving_it_out() {
    let document = document_json();
    let request = operation(&document, "setAccountHolders");
    assert_eq!(clears(request).unwrap(), fields([]));
    assert_eq!(
        nullable(&document, request),
        fields(["from", "members", "periods"])
    );
    let world = World::new().await;
    let account = json!({"name": "Joint", "kind": "checking", "currency": "USD"});
    let account = world.made("accounts", account).await;
    let uri = format!("accounts/{account}/holders");
    let history = json!([
        {"from": null, "members": [world.member]},
        {"from": "2026-10-01", "members": []},
    ]);
    let mut was = json!([]);
    // Puts the history of two periods back, sends the change and says what is held then.
    let mut held_after = async |mut change: Value| {
        let back = json!({"periods": history, "was": was});
        let put = world.done(Method::PUT, &uri, Some(back)).await;
        change["was"] = put["holders"].clone();
        let answer = world.done(Method::PUT, &uri, Some(change)).await;
        was = answer["holders"].clone();
        was.clone()
    };
    let members = json!({"members": [world.member]});
    let periods = json!({"periods": [{"from": null, "members": []}]});
    for (left_out, nulled) in [
        (&members, "from"),
        (&members, "periods"),
        (&periods, "from"),
        (&periods, "members"),
    ] {
        let mut sent = left_out.clone();
        sent[nulled] = Value::Null;
        let expected = held_after(left_out.clone()).await;
        assert_ne!(expected, history, "{nulled}: the change did nothing");
        assert_eq!(held_after(sent).await, expected, "{nulled}");
    }
}

#[tokio::test]
async fn null_for_a_bills_mark_leaves_it_as_it_is() {
    let document = document_json();
    let request = operation(&document, "setBillNames");
    assert_eq!(clears(request).unwrap(), fields([]));
    assert_eq!(
        nullable(&document, request),
        fields(["operations[].approximate"])
    );
    let world = World::new().await;
    let group = world.made("category-groups", json!({"name": "Home"})).await;
    let power = json!({"group": group, "name": "Power", "kind": "expense"});
    let category = world.made("categories", power).await;
    let item = json!({
        "name": "Power", "category": category, "direction": "outflow", "spending": "bill",
        "amount": {"minor_units": 1_000, "currency": "USD"},
        "schedule": {"type": "recurring", "every": 1, "unit": "months", "anchor_on": "2026-01-28"},
    });
    let item = world.made("plan-items", item).await;
    let listed = async || world.done(Method::GET, "bill-names", None).await["items"][0].take();
    let set = async |mark: Option<Value>| {
        let mut one = json!({"item": item, "revision": listed().await["revision"], "names": []});
        if let Some(mark) = mark {
            one["approximate"] = mark;
        }
        let body = json!({"operations": [one]});
        world.done(Method::PUT, "bill-names", Some(body)).await;
        listed().await["approximate"].clone()
    };
    for mark in [true, false] {
        assert_eq!(set(Some(json!(mark))).await, mark);
        assert_eq!(set(Some(Value::Null)).await, mark, "null");
        assert_eq!(set(None).await, mark, "left out");
    }
}
