//! A change that names an older revision is refused with `stale`, which lists what has changed: for
//! every operation of the `OpenAPI` document that takes a revision, so a new one can't leave it out.

use super::operations::Write;
use super::*;

/// What no revision is, so whatever is sent with it is stale.
const OLDER: &str = "older";

fn is_revision(name: &str) -> bool {
    name == "revision" || name.ends_with("_revision")
}

/// The schemas `schema` is made of: what it refers to and its alternatives, itself included.
fn parts<'a>(document: &'a Value, schema: &'a Value) -> Vec<&'a Value> {
    let mut found = vec![schema];
    let mut next = 0;
    while let Some(part) = found.get(next).copied() {
        next += 1;
        if let Some(name) = part["$ref"].as_str() {
            found.push(document.pointer(name.trim_start_matches('#')).unwrap());
        }
        for keyword in ["allOf", "anyOf", "oneOf"] {
            found.extend(part[keyword].as_array().into_iter().flatten());
        }
    }
    found
}

fn takes_a_revision(document: &Value, schema: &Value, depth: usize) -> bool {
    assert!(depth < 20, "a request that holds itself");
    parts(document, schema).into_iter().any(|part| {
        let mut properties = part["properties"].as_object().into_iter().flatten();
        properties
            .any(|(name, inner)| is_revision(name) || takes_a_revision(document, inner, depth + 1))
            || part
                .get("items")
                .is_some_and(|items| takes_a_revision(document, items, depth + 1))
    })
}

/// Puts [`OLDER`] in every place for a revision of `body`, and answers how many there are.
fn make_older(document: &Value, schema: &Value, body: &mut Value) -> usize {
    let mut places = 0;
    for part in parts(document, schema) {
        for (name, inner) in part["properties"].as_object().into_iter().flatten() {
            if is_revision(name) {
                body[name] = json!(OLDER);
                places += 1;
            } else if let Some(value) = body.get_mut(name) {
                places += make_older(document, inner, value);
            }
        }
        if let Some(items) = part.get("items") {
            for value in body.as_array_mut().into_iter().flatten() {
                places += make_older(document, items, value);
            }
        }
    }
    places
}

/// What the refusal of `row` has to list. A new operation that takes a revision goes here.
fn listed(row: &Write) -> Value {
    let named = row.uri.split('/').nth(4).unwrap_or_default();
    let body = row.body.as_ref();
    let transaction = |id: &Value| json!({"kind": "transaction", "id": id});
    let item = |id: &Value| json!({"kind": "plan_item", "id": id});
    match row.operation {
        "updateTransaction" | "deleteTransaction" => json!([transaction(&json!(named))]),
        "batchUpdateTransactions" => json!([transaction(&body.unwrap()["operations"][0]["id"])]),
        "mergeTransactions" => json!([
            transaction(&json!(named)),
            transaction(&body.unwrap()["duplicate"])
        ]),
        "answerBills" => json!([item(&json!(named))]),
        "setBillNames" => json!([item(&body.unwrap()["operations"][0]["item"])]),
        other => panic!("say what {other} lists for an older revision"),
    }
}

#[tokio::test]
async fn every_operation_that_takes_a_revision_says_what_is_stale() {
    let world = world().await;
    let full = world.token_with(TokenAreas::Everything).await;
    let document = serde_json::to_value(document()).unwrap();
    let mut rows = writes(&world).await;
    let mut refused = Vec::new();
    let paths = document["paths"].as_object().unwrap().values();
    for operation in paths.flat_map(|item| item.as_object().unwrap().values()) {
        let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
        let parameters = operation["parameters"].as_array().into_iter().flatten();
        let in_query: Vec<&str> = parameters
            .map(|parameter| parameter["name"].as_str().unwrap())
            .filter(|name| is_revision(name))
            .collect();
        let in_body = takes_a_revision(&document, schema, 0);
        if in_query.is_empty() && !in_body {
            continue;
        }
        let id = operation["operationId"].as_str().unwrap();
        let place = rows.iter().position(|row| row.operation == id);
        let mut row = rows.swap_remove(place.expect("a revision is for a write"));
        let expected = listed(&row);
        if in_body {
            let places = make_older(&document, schema, row.body.as_mut().unwrap());
            assert!(places > 0, "{id}: the row's body has no place for one");
        }
        for name in in_query {
            row.uri = format!("{}?{name}={OLDER}", row.uri);
        }

        let (status, body) = world.call(row.method, &row.uri, &full, row.body).await;

        assert_eq!(status, StatusCode::CONFLICT, "{id}");
        assert_eq!(body["code"], "conflict", "{id}");
        assert!(body["stale"] == expected, "{id}: lists something else");
        refused.push(id);
    }
    refused.sort_unstable();
    let known = [
        "answerBills",
        "batchUpdateTransactions",
        "deleteTransaction",
        "mergeTransactions",
        "setBillNames",
        "updateTransaction",
    ];
    assert_eq!(refused, known);
}

/// Reading again and sending the same change doesn't help with these, so they mustn't say so.
#[tokio::test]
async fn another_conflict_lists_nothing_stale() {
    let world = world().await;
    let full = world.token_with(TokenAreas::Everything).await;
    let account = world.account("One").await;
    let bank = world.connection(&[("Bank", None)]).await;
    let (imported, _) = world.imported(bank, account, "imported").await;
    let other = world.transaction(account, 1, "other").await;
    let uri = format!("/api/v1/transactions/{imported}");
    let (_, read) = world.get(&uri, &full).await;
    let revision = read["revision"].as_str().unwrap();

    let as_read = format!("{uri}?expected_revision={revision}");
    let of_the_bank = world.call(Method::DELETE, &as_read, &full, None).await;
    let dismissal = format!("{uri}/dismiss-duplicate");
    let named = json!({"candidates": [other]});
    let not_asked = world
        .call(Method::POST, &dismissal, &full, Some(named))
        .await;

    for ((status, body), case) in [(of_the_bank, "a bank's record"), (not_asked, "not asked")] {
        assert_eq!(status, StatusCode::CONFLICT, "{case}");
        assert_eq!(body["code"], "conflict", "{case}");
        assert!(body.get("stale").is_none(), "{case}");
    }
}
