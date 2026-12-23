//! "It isn't a duplicate" answers the question the person saw, and no other (spec §8.4): one sent
//! twice, or from a page read before the question changed, never tells apart a pair nobody was
//! shown, which would leave a purchase counted twice in silence.

use axum::http::StatusCode;
use coffer_domain::identity::{Scope, TokenName};
use coffer_domain::ids::TransactionId;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use serde_json::{Value, json};

use super::entered_by_hand::{enter, take_back};
use super::{
    Link, World, account, apply, dismiss_about, flag_with, get, holding, link, one_each, record,
    send, transaction_audit, world,
};

/// Lunches of 12.50 entered on the 2nd and the 5th, and the bank's of the 3rd, asked about with
/// the first: (the bank's, the first, the second).
async fn two_lunches() -> (World, Link, [TransactionId; 3]) {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let near = enter(&world, &checking, 2, -1_250).await;
    let far = enter(&world, &checking, 5, -1_250).await;
    let link = link(&world, &checking).await;
    apply(&world, &link, vec![record("a", 3, -1_250, "CAFE", false)]).await;
    let reported = holding(&world, &link, "a").await.id;
    assert_asks(&world, reported, &[near], "at first").await;
    (world, link, [reported, near, far])
}

async fn assert_asks(world: &World, id: TransactionId, others: &[TransactionId], case: &str) {
    let mut asked = get(world, id).await.duplicate_candidates;
    asked.sort_unstable();
    let mut others = others.to_vec();
    others.sort_unstable();
    assert!(asked == others, "{case}: another question");
}

/// Checks that saying `id` isn't `named` is refused and changes nothing.
async fn assert_refused(world: &World, id: TransactionId, named: &[TransactionId], case: &str) {
    let before = (get(world, id).await, transaction_audit(world).await.len());
    let (status, problem) = dismiss_about(world, id, named).await;
    assert_eq!(status, StatusCode::CONFLICT, "{case}");
    assert_eq!(problem["code"], "conflict", "{case}");
    let said = problem["detail"].as_str().unwrap();
    assert!(said.contains("look at the question again"), "{case}");
    let after = (get(world, id).await, transaction_audit(world).await.len());
    assert!(before == after, "{case}: something changed");
}

/// The button pressed twice, or a request retried once its answer was lost: the second changes
/// nothing and answers with the question there is now, a sync in between or not.
#[tokio::test]
async fn an_answer_sent_twice_answers_one_question() {
    let (world, link, [reported, near, far]) = two_lunches().await;
    let (status, first) = dismiss_about(&world, reported, &[near]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["duplicate_candidates"], json!([far]));
    let audited = transaction_audit(&world).await.len();

    let (status, second) = dismiss_about(&world, reported, &[near]).await;

    assert_eq!(status, StatusCode::OK, "sent twice");
    assert!(second == first, "sent twice: another answer");
    assert_asks(&world, reported, &[far], "sent twice").await;

    apply(&world, &link, vec![record("b", 20, -900, "KIOSK", false)]).await;
    let audited_since = transaction_audit(&world).await.len();
    let (status, _) = dismiss_about(&world, reported, &[near]).await;
    assert_eq!(status, StatusCode::OK, "after a sync");
    assert_asks(&world, reported, &[far], "after a sync").await;
    let audits = transaction_audit(&world).await.len();
    assert_eq!(audits, audited_since, "a retry is recorded");
    assert!(audited_since >= audited, "the audit log only grows");

    let (status, last) = dismiss_about(&world, reported, &[far]).await;
    assert_eq!(status, StatusCode::OK, "the second question");
    assert_eq!(last["flags"], json!([]), "both are answered");
    for named in [vec![near], vec![far, near], vec![]] {
        let (status, again) = dismiss_about(&world, reported, &named).await;
        assert_eq!(status, StatusCode::OK, "every one of them is answered");
        assert!(again == last, "another answer than the last");
    }
}

/// The bank withdraws the other side between the page and the answer: the question is about
/// another purchase.
#[tokio::test]
async fn an_answer_from_before_a_sync_is_refused() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let link = link(&world, &checking).await;
    let reported = |id, day| record(id, day, -1_250, "CAFE", false);
    apply(&world, &link, vec![reported("a", 3), reported("b", 5)]).await;
    let fed = link.provider_account.id;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.end_binding(fed).await.unwrap();
    tx.commit().await.unwrap();
    let entered = enter(&world, &checking, 2, -1_250).await;
    let mut tx = world.server.store.begin().await.unwrap();
    tx.bind_provider_account(fed, checking.id).await.unwrap();
    tx.commit().await.unwrap();
    let near = holding(&world, &link, "a").await.id;
    let far = holding(&world, &link, "b").await.id;
    assert_asks(&world, entered, &[near], "before").await;

    take_back(&world, &link, "a").await;

    assert_asks(&world, entered, &[far], "after").await;
    assert_refused(&world, entered, &[near], "a sync since").await;
}

#[tokio::test]
async fn an_answer_from_before_a_deletion_is_refused() {
    let (world, _, [reported, near, far]) = two_lunches().await;
    let deleted = world.ledger.delete_transaction(&world.alice, near);
    deleted.await.unwrap();
    assert_asks(&world, reported, &[far], "deleted").await;

    assert_refused(&world, reported, &[near], "a deletion since").await;
}

/// The other side left with an unbind, and another provider's is asked about instead.
#[tokio::test]
async fn an_answer_from_before_an_unbind_is_refused() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let entered = enter(&world, &checking, 5, -1_250).await;
    let wrong = link(&world, &checking).await;
    apply(&world, &wrong, vec![record("a", 6, -1_250, "CAFE", false)]).await;
    let other = link(&world, &checking).await;
    let further = record("b", 1, -1_250, "BISTRO", false);
    apply(&world, &other, vec![further]).await;
    let near = holding(&world, &wrong, "a").await.id;
    let far = holding(&world, &other, "b").await.id;

    let syncs = world.server.app_state().sync;
    let unbound = syncs.unbind(&world.alice, wrong.provider_account.id, checking.id);
    assert_eq!(unbound.await.unwrap().transactions_deleted, 1);

    assert_asks(&world, far, &[entered], "unbound").await;
    assert_refused(&world, far, &[], "nothing was asked before").await;
    assert_refused(&world, far, &[near], "of the one deleted").await;
    assert_refused(&world, entered, &[near], "the one entered").await;
}

/// The candidates are named all together, in any order: some of them, or more, are another
/// question.
#[tokio::test]
async fn an_answer_names_every_candidate_in_any_order() {
    let world = world().await;
    let checking = account(&world, "Checking").await;
    let links = [
        link(&world, &checking).await,
        link(&world, &checking).await,
        link(&world, &checking).await,
        link(&world, &checking).await,
    ];
    let links: Vec<_> = links.iter().collect();
    let ids = one_each(&world, &links, &[-1, -2, -3, -4]).await;
    flag_with(&world, ids[0], &[ids[1], ids[2]]).await;

    assert_refused(&world, ids[0], &[], "none").await;
    assert_refused(&world, ids[0], &[ids[1]], "one of two").await;
    assert_refused(&world, ids[0], &[ids[1], ids[2], ids[3]], "one more").await;
    assert_refused(&world, ids[0], &[ids[1], ids[2], ids[0]], "itself").await;

    let mut named = get(&world, ids[0]).await.duplicate_candidates;
    named.reverse();
    let (status, answer) = dismiss_about(&world, ids[0], &named).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["duplicate_candidates"], json!([]));
}

/// A transaction in an account the token isn't shown is answered as one there isn't.
#[tokio::test]
async fn an_id_the_caller_cannot_see_answers_as_an_unknown_one() {
    let (world, _, [reported, near, _]) = two_lunches().await;
    let shown = get(&world, reported).await.account;
    let hidden = account(&world, "Savings").await;
    let hidden = enter(&world, &hidden, 3, -1_250).await;
    let created = world.server.agent_tokens.create(
        &world.alice,
        coffer_server::auth::Check::AssumedForTests,
        coffer_server::auth::NewToken {
            name: TokenName::parse("one account").unwrap(),
            scope: Scope::Write,
            lifetime: None,
            grants: vec![TokenGrant {
                target: GrantTarget::Account(shown),
                level: AccountLevel::Write,
            }],
            areas: coffer_server::testkit::unlimited_areas(Scope::Write),
        },
    );
    let (_, token) = created.await.unwrap();
    let uri = format!("/api/v1/transactions/{reported}/dismiss-duplicate");
    let mut answers = Vec::new();
    for id in [hidden, TransactionId::new()] {
        for named in [vec![id], vec![near, id]] {
            let body = json!({ "candidates": named });
            answers.push(send(&world, &token, &uri, Some(body), None).await);
        }
    }
    assert_eq!(answers[0].0, StatusCode::CONFLICT);
    assert!(
        answers.iter().all(|one| *one == answers[0]),
        "the answers tell them apart"
    );
}

/// An answer that names nothing it is about isn't taken for one about whatever is asked now.
#[tokio::test]
async fn an_answer_without_candidates_is_refused() {
    let (world, _, [reported, near, _]) = two_lunches().await;
    let uri = format!("/api/v1/transactions/{reported}/dismiss-duplicate");
    let bodies: [Option<Value>; 3] = [
        None,
        Some(json!({})),
        Some(json!({"candidates": [near], "all": true})),
    ];
    for body in bodies {
        let (status, _) = send(&world, &world.write, &uri, body, None).await;
        assert!(status.is_client_error(), "taken as an answer");
        assert_asks(&world, reported, &[near], "refused").await;
    }
}
