//! The `revision` a transaction is read with, and the change that names it (spec §8.4, "Changing
//! what was read"): refused once someone else has changed the transaction since.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::{
    SecretToken, World, account, call, category, get, id, list_page, patch, request, send_raw,
    transaction, transaction_updates, world,
};

const BATCH: &str = "/api/v1/transactions/batch";
const READ_AGAIN: &str = "has changed since the revision you sent: read it again, look at what \
                          it says now, and send the revision it has then";

async fn send(
    world: &World,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call(&world.server, method, uri, &world.write, body).await
}

async fn try_patch(world: &World, transaction: &str, body: Value) -> (StatusCode, Value) {
    let uri = format!("/api/v1/transactions/{transaction}");
    send(world, Method::PATCH, &uri, Some(body)).await
}

/// One transaction of -10.00, with the categories an agent and a person would file it in.
async fn filed_by_two(world: &World) -> (String, Value, Value) {
    let account = account(world, "Checking").await;
    let of_agent = category(world, "Groceries").await;
    let of_person = category(world, "Gifts").await;
    let transaction = transaction(world, &account, "2026-10-05", -1_000, "SHOP").await;
    let whole = |category: String| json!([{"category": category, "minor_units": -1_000}]);
    (transaction, whole(of_agent), whole(of_person))
}

/// What an agent read a minute ago replaces what a person did since only if it doesn't say
/// which version it read.
#[tokio::test]
async fn a_patch_of_a_version_someone_changed_since_is_refused_and_writes_nothing() {
    let world = world().await;
    let (transaction, of_agent, of_person) = filed_by_two(&world).await;
    let read = get(&world, &transaction).await;
    let filed = patch(&world, &transaction, json!({"splits": of_person})).await;
    let audited = transaction_updates(&world).await.len();

    let (status, refused) = try_patch(
        &world,
        &transaction,
        json!({"expected_revision": read["revision"], "splits": of_agent, "review": "reviewed"}),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "conflict");
    let detail = format!("transaction {transaction} {READ_AGAIN}");
    assert_eq!(refused["detail"], detail);
    assert_eq!(get(&world, &transaction).await, filed);
    assert_eq!(transaction_updates(&world).await.len(), audited);

    // Having read it again, the agent may decide to file it all the same.
    let (status, now) = try_patch(
        &world,
        &transaction,
        json!({"expected_revision": filed["revision"], "splits": of_agent}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(now["splits"][0]["category"], of_agent[0]["category"]);
}

/// Left out, or `null`, nothing is compared: a caller from before revisions changes nothing.
#[tokio::test]
async fn a_patch_without_a_revision_replaces_what_is_there_as_before() {
    let world = world().await;
    let (transaction, of_agent, of_person) = filed_by_two(&world).await;
    for expected in [json!({}), json!({"expected_revision": null})] {
        patch(&world, &transaction, json!({"splits": of_person})).await;
        let mut body = expected;
        body["splits"] = of_agent.clone();
        let replaced = patch(&world, &transaction, body).await;
        assert_eq!(replaced["splits"][0]["category"], of_agent[0]["category"]);
    }
}

/// The revision comes first: one of an amount that changed since must not read as a mistake in
/// the splits. Whatever isn't a revision at all matches none.
#[tokio::test]
async fn a_revision_is_compared_before_the_rest_and_never_echoed() {
    let world = world().await;
    let (transaction, ..) = filed_by_two(&world).await;
    let not_summing = json!([{"category": transaction, "minor_units": -1}]);
    for expected in ["", "2026-10-05T00:00:00Z", "zz\u{0}zz"] {
        let (status, refused) = try_patch(
            &world,
            &transaction,
            json!({"expected_revision": expected, "splits": not_summing}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(refused["code"], "conflict");
        assert!(expected.is_empty() || !refused.to_string().contains(expected));
    }
}

/// A revision says nothing to a token that can't write there: the refusals stay what they were.
#[tokio::test]
async fn a_revision_is_not_compared_for_who_may_not_write() {
    let world = world().await;
    let (transaction, ..) = filed_by_two(&world).await;
    let read_only = super::read_token(&world).await;
    let revision = get(&world, &transaction).await["revision"].clone();
    for expected in [revision, json!("another")] {
        let (status, refused) = call(
            &world.server,
            Method::PATCH,
            &format!("/api/v1/transactions/{transaction}"),
            &read_only,
            Some(json!({"expected_revision": expected, "review": "reviewed"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_ne!(refused["code"], "conflict");
    }
}

#[tokio::test]
async fn a_batch_with_one_version_changed_since_names_it_and_applies_nothing() {
    let world = world().await;
    let account = account(&world, "Checking").await;
    let mut read = Vec::new();
    for day in ["2026-10-05", "2026-10-06", "2026-10-07"] {
        let one = transaction(&world, &account, day, -1_000, "SHOP").await;
        read.push(get(&world, &one).await);
    }
    let changed = id(&read[1]);
    patch(&world, &changed, json!({"notes": "a present"})).await;
    let operations = |read: &[Value]| {
        let operations: Vec<Value> = read
            .iter()
            .map(|one| {
                json!({"id": one["id"], "patch": {
                    "expected_revision": one["revision"], "review": "reviewed", "notes": "bulk",
                }})
            })
            .collect();
        json!({ "operations": operations })
    };

    let (status, refused) = send(&world, Method::POST, BATCH, Some(operations(&read))).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "conflict");
    let detail = format!("operations[1]: transaction {changed} {READ_AGAIN}");
    assert_eq!(refused["detail"], detail);
    let stale = json!([{"kind": "transaction", "id": changed}]);
    assert_eq!(refused["stale"], stale);
    for one in &mut read {
        let now = get(&world, &id(one)).await;
        assert_eq!(now["review"], "unreviewed");
        assert_ne!(now["notes"], "bulk");
        *one = now;
    }

    let (status, done) = send(&world, Method::POST, BATCH, Some(operations(&read))).await;
    assert_eq!(status, StatusCode::OK);
    // What it answers is what the next change of each may name.
    for one in done["items"].as_array().unwrap() {
        assert_eq!(one["review"], "reviewed");
        assert_eq!(get(&world, &id(one)).await["revision"], one["revision"]);
    }
}

/// Every field a person sets moves the revision, and moves it again when it goes back: what was
/// read is a moment, not a value. A category renamed or archived is another thing's change.
#[tokio::test]
async fn a_revision_moves_with_each_change_and_only_then() {
    let world = world().await;
    let (transaction, of_agent, _) = filed_by_two(&world).await;
    let member = world.alice.member;
    let mut seen = vec![get(&world, &transaction).await["revision"].clone()];
    for change in [
        json!({"notes": "a present"}),
        json!({"notes": null}),
        json!({"payee": "Corner shop"}),
        json!({"payee": null}),
        json!({"assignee": member}),
        json!({"splits": of_agent}),
        json!({"splits": [
            {"category": of_agent[0]["category"], "minor_units": -400},
            {"category": of_agent[0]["category"], "minor_units": -600},
        ]}),
        json!({"review": "reviewed"}),
        json!({"review": "unreviewed"}),
    ] {
        world
            .server
            .clock
            .advance(jiff::SignedDuration::from_secs(1));
        let changed = patch(&world, &transaction, change.clone()).await;
        let revision = changed["revision"].clone();
        assert!(revision.is_string());
        assert!(!seen.contains(&revision), "{change}");
        assert_eq!(get(&world, &transaction).await["revision"], revision);
        assert_eq!(
            patch(&world, &transaction, change).await["revision"],
            revision
        );
        seen.push(revision);
    }

    let last = seen.last().unwrap();
    let filed_in = of_agent[0]["category"].as_str().unwrap();
    for change in [json!({"name": "Food"}), json!({"archived": true})] {
        let uri = format!("/api/v1/categories/{filed_in}");
        let (status, _) = send(&world, Method::PATCH, &uri, Some(change)).await;
        assert_eq!(status, StatusCode::OK);
    }
    let page = list_page(&world, "").await;
    assert_eq!(page["items"][0]["revision"], *last);
}

#[tokio::test]
async fn deleting_a_version_someone_changed_since_is_refused() {
    let world = world().await;
    let (transaction, ..) = filed_by_two(&world).await;
    let deleting = |revision: &Value| {
        let revision = revision.as_str().unwrap();
        format!("/api/v1/transactions/{transaction}?expected_revision={revision}")
    };
    let read = get(&world, &transaction).await;
    let noted = patch(&world, &transaction, json!({"notes": "keep"})).await;

    let (status, refused) = send(&world, Method::DELETE, &deleting(&read["revision"]), None).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "conflict");
    assert_eq!(get(&world, &transaction).await, noted);
    // A guard misspelt is refused: passed over, it would delete with nothing compared.
    let misspelt = deleting(&read["revision"]).replace("expected_revision", "expected_revison");
    let (status, _) = send(&world, Method::DELETE, &misspelt, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(get(&world, &transaction).await, noted);
    let (status, _) = send(&world, Method::DELETE, &deleting(&noted["revision"]), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// A replay is the answer to the first request, the revision of that moment included, however
/// the transaction has changed since: naming it then is a 409 like any old one.
#[tokio::test]
async fn a_replayed_create_answers_the_revision_it_first_did() {
    let world = world().await;
    let account = account(&world, "Checking").await;
    let body = json!({"account": account, "posted_on": "2026-10-05", "minor_units": -1_000,
                      "description": "SHOP"});
    let creating = async |token: &SecretToken| {
        let uri = "/api/v1/transactions";
        send_raw(
            &world.server,
            request(Method::POST, uri, token, Some(&body), Some("one")),
        )
        .await
    };
    let (status, first) = creating(&world.write).await;
    assert_eq!(status, StatusCode::CREATED);
    let created: Value = serde_json::from_str(&first).unwrap();
    let transaction = id(&created);
    assert_eq!(
        get(&world, &transaction).await["revision"],
        created["revision"]
    );
    patch(&world, &transaction, json!({"notes": "a present"})).await;

    assert_eq!(creating(&world.write).await, (StatusCode::CREATED, first));

    let stale = json!({"expected_revision": created["revision"], "notes": "mine"});
    let (status, _) = try_patch(&world, &transaction, stale).await;
    assert_eq!(status, StatusCode::CONFLICT);
}
