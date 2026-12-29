//! What each operation counts as in `getAgentActivity`: one call that changes one thing is one
//! change. It walks every write there is, so a new one can't count more without a reason here.

use std::collections::BTreeMap;

use super::operations::Write;
use super::state::real_writes;
use super::*;
use crate::grants::state::{ask, world_with_passkey};

/// How many changes of each kind the agents made, of whichever token.
async fn counts(world: &World, reader: &SecretToken) -> BTreeMap<String, u64> {
    let uri = "/api/v1/agent-activity?from=2027-01-01&to=2027-01-31";
    let (status, report) = world.get(uri, reader).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let mut counts = BTreeMap::new();
    for agent in report["agents"].as_array().unwrap() {
        for one in agent["kinds"].as_array().unwrap() {
            let kind = one["kind"].as_str().unwrap().to_owned();
            *counts.entry(kind).or_default() += one["changes"].as_u64().unwrap();
        }
    }
    counts
}

/// What was counted since `before`.
async fn since(
    world: &World,
    reader: &SecretToken,
    before: &BTreeMap<String, u64>,
) -> Vec<(String, u64)> {
    let now = counts(world, reader).await.into_iter();
    let more = now.map(|(kind, count)| {
        let had = before.get(&kind).copied().unwrap_or_default();
        (kind, count - had)
    });
    more.filter(|(_, count)| *count > 0).collect()
}

/// The operations whose call in the walk doesn't count one change, each with how many, and why.
const NOT_ONE: [(&str, u64, &str); 10] = [
    ("whatIfForecast", 0, "it stores nothing"),
    ("previewStatementImport", 0, "only a person asks, no agent"),
    ("importStatement", 0, "only a person imports, no agent"),
    ("undoStatementImport", 0, "only a person undoes, no agent"),
    ("answerAgentQuestion", 0, "only a person answers, no agent"),
    (
        "createAgentQuestion",
        0,
        "it is what an agent asks, and changes nothing of the household's",
    ),
    (
        "createAgentReport",
        0,
        "it is what an agent says, and changes nothing of the household's",
    ),
    ("createAppSession", 0, "it takes no credential, so no agent"),
    (
        "endAppSession",
        0,
        "only the phone app has a session to end",
    ),
    (
        "createAccountForProviderAccount",
        2,
        "it creates an account and binds it, and neither entry says that it goes with the other",
    ),
];

#[tokio::test]
async fn a_call_that_changes_one_thing_counts_one() {
    let (world, mut auth) = world_with_passkey().await;
    let full = world.token_with(TokenAreas::Everything).await;
    let by_agent = full.expose_secret();
    let rows = real_writes(&world, &mut auth, by_agent).await;
    let phone = world.phone(&mut auth).await;
    let mut wrong = Vec::new();
    for row in rows {
        let Write {
            operation,
            needs,
            method,
            uri,
            body,
        } = row;
        let before = counts(&world, &full).await;
        let by = if operation == "endAppSession" || needs == Needs::Person {
            &phone
        } else {
            by_agent
        };
        let answer = ask(&world, method, &uri, by, &[], body.as_ref()).await;
        assert!(answer.status.is_success(), "{operation}: {}", answer.body);
        let counted = since(&world, &full, &before).await;
        let other = NOT_ONE.iter().find(|(name, ..)| *name == operation);
        let expected = other.map_or(1, |(_, count, _)| *count);
        if counted.iter().map(|(_, count)| count).sum::<u64>() != expected {
            wrong.push(format!("{operation}: {counted:?} and not {expected}"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// The merge ends the duplicate's link too, and that goes with it.
#[tokio::test]
async fn a_merge_that_discards_a_transfer_link_counts_one() {
    let world = world().await;
    let (account, other) = (world.account("One").await, world.account("Two").await);
    let full = world.token_with(TokenAreas::Everything).await;
    let bank = world.connection(&[("Bank", None)]).await;
    let kept = world.transaction(account, 3, "kept").await;
    let (duplicate, _) = world.imported(bank, account, "duplicate").await;
    world.flag_duplicate(duplicate, kept).await;
    let into = json!({"account": other, "posted_on": "2026-10-03", "minor_units": 2_500,
                      "description": "moved"});
    let uri = "/api/v1/transactions";
    let (_, into) = world.call(Method::POST, uri, &full, Some(into)).await;
    let legs = json!({"outflow": duplicate, "inflow": into["id"]});
    let uri = "/api/v1/transfer-links";
    let (status, link) = world.call(Method::POST, uri, &full, Some(legs)).await;
    assert_eq!(status, StatusCode::CREATED, "{link}");
    let revision = async |id: TransactionId| {
        let uri = format!("/api/v1/transactions/{id}");
        world.get(&uri, &full).await.1["revision"].clone()
    };
    let merge = json!({"duplicate": duplicate, "discard_duplicate_state": true,
                       "expected_revision": revision(kept).await,
                       "expected_duplicate_revision": revision(duplicate).await});

    let before = counts(&world, &full).await;
    let uri = format!("/api/v1/transactions/{kept}/merge");
    let (status, merged) = world.call(Method::POST, &uri, &full, Some(merge)).await;
    assert_eq!(status, StatusCode::OK, "{merged}");

    let link = format!("/api/v1/transfer-links/{}", link["id"].as_str().unwrap());
    assert_eq!(world.get(&link, &full).await.0, StatusCode::NOT_FOUND);
    let counted = since(&world, &full, &before).await;
    assert_eq!(counted, [("duplicates".to_owned(), 1)]);
}

/// The purchases that an unbinding deletes go with it, however many. One deleted by itself counts.
#[tokio::test]
async fn an_unbinding_counts_one_whatever_it_deletes() {
    let world = world().await;
    let account = world.account("One").await;
    let full = world.token_with(TokenAreas::Everything).await;
    let bank = world.connection(&[("Bank", Some(account))]).await;
    for description in ["first", "second"] {
        world.imported(bank, account, description).await;
    }
    let listed = world.server.store.list_provider_accounts(Some(bank)).await;
    let fed = listed.unwrap()[0].id;

    let before = counts(&world, &full).await;
    let uri = format!("/api/v1/provider-accounts/{fed}/unbind");
    let body = json!({"account": account});
    let (status, unbound) = world.call(Method::POST, &uri, &full, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{unbound}");

    let uri = format!("/api/v1/transactions?account={account}");
    let left = world.get(&uri, &full).await.1;
    assert_eq!(left["items"], json!([]), "it deleted them");
    let counted = since(&world, &full, &before).await;
    assert_eq!(counted, [("accounts".to_owned(), 1)]);
}
