//! More rules run side by side than there are places (limits spec §5): those past the fourth
//! wait their turn, first come first served, and hold nothing meanwhile. One is refused only
//! after 25 seconds, with nothing done.
//!
//! `one_connection` runs these on a server with a single database connection too, where a run
//! that kept it while it waits would fail the writes made meanwhile.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use coffer_domain::ids::TransactionId;
use coffer_server::testkit::event_signal;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::{World, world};

/// How long anything here may take before the test fails.
const WAIT: Duration = Duration::from_secs(20);

/// A rule and the one transaction it matches.
struct Rule {
    id: String,
    fills: TransactionId,
}

async fn with_rules(count: usize) -> (World, Vec<Rule>) {
    let world = world().await;
    let account = world.account("Everyday").await;
    let feed = world.feed(&account).await;
    let groceries = world.category("Groceries").await;
    let mut rules = Vec::new();
    for number in 0..count {
        let shop = format!("SHOP-{number}");
        let fills = world.arrive(&feed, &shop, -100, &shop).await;
        let id = world.filing(&shop, groceries).await;
        rules.push(Rule { id, fills });
    }
    (world, rules)
}

/// Sends the run of `rule`, and returns once it waits for its turn.
async fn send_and_wait(world: &World, rule: &Rule) -> JoinHandle<(StatusCode, Value)> {
    let asks = event_signal("a rule asks for a place to work in", "rule", &rule.id);
    let sent = world.sent(Method::POST, &format!("/api/v1/rules/{}/apply", rule.id));
    tokio::time::timeout(WAIT, asks.notified()).await.unwrap();
    sent
}

/// Which rules ran, in the order they did.
async fn ran(world: &World) -> Vec<String> {
    let runs = world.events("rule.apply").await;
    runs.into_iter().map(|run| run.entity_id).collect()
}

/// A write that must go through while rules wait.
async fn someone_else_writes(world: &World) {
    let group = Some(json!({"name": "Home"}));
    let uri = "/api/v1/category-groups";
    let writing = world.call(Method::POST, uri, &world.write, group);
    let (status, _) = tokio::time::timeout(WAIT, writing).await.unwrap();
    assert_eq!(status, StatusCode::CREATED);
}

/// As many as an agent sends side by side. With one place free they run one by one, so the
/// order they ran in is the order they were given it.
#[tokio::test]
async fn six_runs_side_by_side_all_get_their_turn_in_the_order_they_came() {
    let (world, rules) = with_rules(6).await;
    let mut taken = world.ledger.take_rule_places().await;
    let mut sent = Vec::new();
    for rule in &rules {
        sent.push(send_and_wait(&world, rule).await);
    }

    someone_else_writes(&world).await;
    assert!(ran(&world).await.is_empty(), "none has its turn yet");

    taken.free_one();
    for run in sent {
        let (status, done) = tokio::time::timeout(WAIT, run).await.unwrap().unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(done["changed"], 1);
    }
    let expected: Vec<String> = rules.iter().map(|rule| rule.id.clone()).collect();
    assert!(ran(&world).await == expected, "first come, first served");
    for rule in &rules {
        assert_eq!(world.stored(rule.fills).await.splits.len(), 1);
    }
}

#[tokio::test]
async fn a_run_is_refused_after_25_seconds_with_nothing_done_and_then_works() {
    let (world, rules) = with_rules(1).await;
    let taken = world.ledger.take_rule_places().await;
    let sent = send_and_wait(&world, &rules[0]).await;

    // Only the run waits for the clock here, and nothing for the database.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(20)).await;
    tokio::task::yield_now().await;
    assert!(!sent.is_finished(), "it still waits after 20 seconds");
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::time::resume();

    let (status, problem) = tokio::time::timeout(WAIT, sent).await.unwrap().unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["code"], "busy");
    assert_eq!(problem["outcome"], "not_started");
    assert_eq!(problem["retry_after"], 5);
    assert!(ran(&world).await.is_empty(), "nothing was done");
    assert_eq!(world.stored(rules[0].fills).await.splits.len(), 0);

    drop(taken);
    let done = world.run(&rules[0].id).await;
    assert_eq!(done["changed"], 1);
}

#[tokio::test]
async fn a_token_ended_while_its_run_waits_runs_nothing() {
    let (world, rules) = with_rules(1).await;
    let taken = world.ledger.take_rule_places().await;
    let sent = send_and_wait(&world, &rules[0]).await;

    let tokens = &world.server.agent_tokens;
    let ended = tokens.list_own(&world.alice).await.unwrap()[0].id;
    tokens.revoke(&world.alice, ended).await.unwrap();
    drop(taken);

    let (status, _) = tokio::time::timeout(WAIT, sent).await.unwrap().unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(ran(&world).await.is_empty(), "nothing was done");
}
