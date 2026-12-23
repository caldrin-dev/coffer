//! The balance and sync tools, and the reads of connections, sync runs and rules.

use coffer_domain::policy::WriteArea;
use serde_json::{Value, json};

use super::writer::{connection, problem, value, writers};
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
    let shown = list["items"][0].as_object().unwrap();
    assert!(
        !shown.keys().any(|key| key.contains("credential")),
        "a connection shows no credential"
    );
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
    says("set_account_balance", &["next sync can replace"]);
    says(
        "request_sync",
        &["only requests", "`sync_in_progress`", "`sync_rate_limited`"],
    );
    // Asked again once the run is done, it queues another.
    assert_eq!(
        named("request_sync")["annotations"]["idempotentHint"],
        false
    );
}
