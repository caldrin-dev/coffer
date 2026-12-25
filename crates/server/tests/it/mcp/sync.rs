//! The balance and sync tools, and the reads of connections, sync runs and rules.

use base64::Engine as _;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use coffer_domain::ids::SyncRunId;
use coffer_domain::policy::WriteArea;
use jiff::SignedDuration;
use serde_json::{Value, json};

use super::writer::{PLANTED_CREDENTIAL, connection, problem, value, writers};
use super::{rpc, tool};

#[tokio::test]
async fn a_balance_is_recorded_for_one_day_of_one_account() {
    let writers = writers().await;
    let account = writers.account("Checking").await;
    let token = writers.writer_of(WriteArea::Balances).await;
    let server = &writers.server;
    let arguments = json!({"account_id": account, "on": "2026-10-01", "minor_units": 1234});

    let set = value(tool(server, &token, "set_account_balance", arguments).await);

    assert_eq!(set["balance"]["minor_units"], 1234);
    let one = json!({"account_id": account});
    let list = value(tool(server, &token, "list_account_balances", one).await);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_day_to_come_is_refused_and_a_recorded_balance_is_taken_back() {
    let writers = writers().await;
    let account = writers.account("Checking").await;
    let token = writers.writer_of(WriteArea::Balances).await;
    let server = &writers.server;
    let slip = json!({"account_id": account, "on": "2062-10-01", "minor_units": 1234});
    let refused = problem(tool(server, &token, "set_account_balance", slip).await);
    assert_eq!(refused["code"], "invalid");
    assert_eq!(
        refused["detail"],
        "a balance can't be recorded for a day after today"
    );
    let recorded = json!({"account_id": account, "on": "2026-10-01", "minor_units": 1234});
    value(tool(server, &token, "set_account_balance", recorded).await);

    let day = json!({"account_id": account, "on": "2026-10-01"});
    let done = value(tool(server, &token, "remove_account_balance", day.clone()).await);

    assert_eq!(done, json!({}));
    let one = json!({"account_id": account});
    let list = value(tool(server, &token, "list_account_balances", one).await);
    assert_eq!(list["items"], json!([]));
    let again = problem(tool(server, &token, "remove_account_balance", day).await);
    assert_eq!(again["code"], "not_found");
}

#[tokio::test]
async fn a_sync_is_queued_and_refused_while_one_waits() {
    let writers = writers().await;
    let bank = connection(&writers.server, writers.alice.member).await;
    let token = writers.writer_of(WriteArea::Sync).await;
    let server = &writers.server;
    let arguments = json!({"connection_id": bank});

    let run = value(tool(server, &token, "request_sync", arguments.clone()).await);
    assert_eq!(run["status"], "queued");
    let again = problem(tool(server, &token, "request_sync", arguments.clone()).await);
    assert_eq!(again["code"], "sync_in_progress");

    let runs = value(tool(server, &token, "list_sync_runs", arguments).await);
    assert_eq!(runs["items"].as_array().unwrap().len(), 1);
    let list = value(tool(server, &token, "list_connections", json!({})).await);
    for answer in [&run, &runs, &list] {
        assert!(!shows_credential(answer), "an answer shows no credential");
    }
}

/// Whether a member named for a credential, or the planted one in any spelling, is anywhere
/// in `answer`.
fn shows_credential(answer: &Value) -> bool {
    let bytes = PLANTED_CREDENTIAL.as_bytes();
    let pairs: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let hex = pairs.concat();
    let spellings = [
        PLANTED_CREDENTIAL.to_owned(),
        hex,
        BASE64_STANDARD.encode(bytes),
        BASE64_URL_SAFE_NO_PAD.encode(bytes),
        json!(bytes).to_string(),
    ];
    let text = answer.to_string();
    spellings.iter().any(|spelling| text.contains(spelling)) || has_credential_member(answer)
}

fn has_credential_member(value: &Value) -> bool {
    match value {
        Value::Object(object) => object
            .iter()
            .any(|(key, nested)| key.contains("credential") || has_credential_member(nested)),
        Value::Array(items) => items.iter().any(has_credential_member),
        _ => false,
    }
}

#[tokio::test]
async fn a_sync_asked_too_soon_is_told_how_long_to_wait() {
    let writers = writers().await;
    let bank = connection(&writers.server, writers.alice.member).await;
    let token = writers.writer_of(WriteArea::Sync).await;
    let server = &writers.server;
    let arguments = json!({"connection_id": bank});
    let run = value(tool(server, &token, "request_sync", arguments.clone()).await);
    let run_id: SyncRunId = run["id"].as_str().unwrap().parse().unwrap();
    server.sync.run(run_id).await.unwrap();
    server.clock.advance(SignedDuration::from_mins(10));

    let refused = problem(tool(server, &token, "request_sync", arguments).await);

    assert_eq!(refused["code"], "sync_rate_limited");
    // SimpleFin's minimum interval is an hour.
    assert_eq!(refused["retry_after"], 3000);
}

/// What `not_started` promises: no run was queued, and the same call after the wait is right.
#[tokio::test]
async fn a_sync_asked_too_soon_was_not_started_and_the_same_call_works_after_the_wait() {
    let writers = writers().await;
    let bank = connection(&writers.server, writers.alice.member).await;
    let token = writers.writer_of(WriteArea::Sync).await;
    let server = &writers.server;
    let arguments = json!({"connection_id": bank});
    let run = value(tool(server, &token, "request_sync", arguments.clone()).await);
    let run_id: SyncRunId = run["id"].as_str().unwrap().parse().unwrap();
    server.sync.run(run_id).await.unwrap();
    server.clock.advance(SignedDuration::from_mins(10));

    let refused = problem(tool(server, &token, "request_sync", arguments.clone()).await);

    assert_eq!(refused["outcome"], "not_started");
    let runs = value(tool(server, &token, "list_sync_runs", arguments.clone()).await);
    assert_eq!(runs["items"].as_array().unwrap().len(), 1, "the first one");
    let wait = refused["retry_after"].as_i64().unwrap();
    server.clock.advance(SignedDuration::from_secs(wait));
    let again = value(tool(server, &token, "request_sync", arguments).await);
    assert_eq!(again["status"], "queued");
}

#[tokio::test]
async fn the_balance_and_sync_tools_say_what_they_do_not_promise() {
    let writers = writers().await;
    let areas = [WriteArea::Balances, WriteArea::Sync];
    let token = writers.writer_with(areas).await;
    let answer = rpc(&writers.server, &token, "tools/list", json!({})).await;
    let tools = answer["result"]["tools"].as_array().unwrap();
    let named = |name: &str| -> &Value { tools.iter().find(|tool| tool["name"] == name).unwrap() };
    let says = |name: &str, words: &[&str]| {
        let description = named(name)["description"].as_str().unwrap();
        for word in words {
            assert!(description.contains(word), "{name}: {word}");
        }
    };
    says(
        "set_account_balance",
        &["next sync can replace", "Never give a day after today"],
    );
    says(
        "request_sync",
        &[
            "only requests",
            "`sync_in_progress`",
            "`sync_rate_limited`",
            "wait `retry_after` seconds",
        ],
    );
    // Asked again once the run is done, it queues another.
    assert_eq!(
        named("request_sync")["annotations"]["idempotentHint"],
        false
    );
}
