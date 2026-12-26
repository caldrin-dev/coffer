//! What a sync, a question or an answer changes in a transaction moves its `revision`, and a
//! merge that names the versions it was decided on is refused once either has changed (spec
//! §8.4, "Changing what was read").

use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::ids::TransactionId;
use coffer_server::http::router;
use coffer_server::ledger::transactions::{Patch, TransactionPatch};
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::{
    World, account, apply, dismiss, flagged_pair, get, holding, link, merge, patch, record,
    transaction_audit, unmerge, world,
};

/// The transaction as the API answers it.
async fn read(world: &World, id: TransactionId) -> Value {
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/transactions/{id}"))
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", world.write.expose_secret()),
        )
        .body(axum::body::Body::empty())
        .unwrap();
    let response = router(world.server.app_state())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

async fn revision(world: &World, id: TransactionId) -> String {
    let read = read(world, id).await;
    read["revision"].as_str().unwrap().to_owned()
}

fn noted(notes: &str) -> TransactionPatch {
    TransactionPatch {
        notes: Patch::Set(notes.to_owned()),
        ..TransactionPatch::default()
    }
}

/// The clock stands still throughout: a revision is what the transaction says, not when.
#[tokio::test]
async fn what_a_sync_an_answer_or_an_unmerge_changes_moves_the_revision() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let link = link(&world, &checking).await;
    let hold = |amount| record("one", 10, amount, "CORNER SHOP", true);
    apply(&world, &link, vec![hold(-1_000)]).await;
    let one = holding(&world, &link, "one").await.id;
    let first = revision(&world, one).await;

    apply(&world, &link, vec![hold(-1_000)]).await;
    assert!(
        revision(&world, one).await == first,
        "the same record again"
    );

    apply(&world, &link, vec![hold(-1_100)]).await;
    let amount = revision(&world, one).await;
    assert!(amount != first, "another amount");

    let posted = record("one", 12, -1_100, "CORNER SHOP", false);
    apply(&world, &link, vec![posted]).await;
    assert!(revision(&world, one).await != amount, "posted, another day");

    let (pending, posted) = flagged_pair(&world, &link).await;
    let asked = revision(&world, posted).await;
    assert_eq!(dismiss(&world, posted).await.0, StatusCode::OK);
    let answered = revision(&world, posted).await;
    assert!(answered != asked, "a question answered");

    let body = json!({ "duplicate": pending });
    let (status, merged) = merge(&world, posted, body).await;
    assert_eq!(status, StatusCode::OK);
    let merged = merged["revision"].as_str().unwrap().to_owned();
    assert!(merged != answered, "merged");
    assert!(
        revision(&world, posted).await == merged,
        "as it was answered"
    );

    let moved = get(&world, posted).await.sources[0].id;
    let (status, parted) = unmerge(&world, posted, moved, None).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(revision(&world, posted).await != merged, "un-merged");
    let parted_id: TransactionId = parted["id"].as_str().unwrap().parse().unwrap();
    assert!(
        parted["revision"] == revision(&world, parted_id).await,
        "the one parted, as it was answered"
    );
}

/// `discard_duplicate_state` agrees to lose what the duplicate held when it was read, not what
/// a person wrote on it since.
#[tokio::test]
async fn a_merge_decided_on_an_older_version_of_either_is_refused() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let link = link(&world, &checking).await;
    let (pending, posted) = flagged_pair(&world, &link).await;

    for (changed, case) in [(pending, "the duplicate"), (posted, "the one kept")] {
        let body = json!({
            "duplicate": pending,
            "discard_duplicate_state": true,
            "expected_revision": revision(&world, posted).await,
            "expected_duplicate_revision": revision(&world, pending).await,
        });
        patch(&world, changed, noted(case)).await;
        let before = (read(&world, pending).await, read(&world, posted).await);
        let audited = transaction_audit(&world).await.len();

        let (status, refused) = merge(&world, posted, body).await;

        assert_eq!(status, StatusCode::CONFLICT, "{case}");
        assert_eq!(refused["code"], "conflict", "{case}");
        let named = format!("transaction {changed} has changed since");
        let said = refused["detail"].as_str().unwrap();
        assert!(said.starts_with(&named), "{case}: names the other");
        let stale = json!([{"kind": "transaction", "id": changed}]);
        assert!(
            refused["stale"] == stale,
            "{case}: lists more, or the other"
        );
        let after = (read(&world, pending).await, read(&world, posted).await);
        assert!(before == after, "{case}: something changed");
        assert_eq!(transaction_audit(&world).await.len(), audited, "{case}");
    }

    let body = json!({
        "duplicate": pending,
        "discard_duplicate_state": true,
        "expected_revision": revision(&world, posted).await,
        "expected_duplicate_revision": revision(&world, pending).await,
    });
    assert_eq!(merge(&world, posted, body).await.0, StatusCode::OK);
}
