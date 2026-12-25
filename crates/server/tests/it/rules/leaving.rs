//! A run, or a taking back, whose client goes away or whose server is told to stop (limits spec
//! §5): it goes on to its end without the client, still asks before each batch whether the actor
//! may, and ends between two batches when the server stops.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use coffer_domain::ids::TransactionId;
use coffer_server::cli::serve_with;
use coffer_server::testkit::browser::{Browser, Reply};
use coffer_server::testkit::event_signal;
use secrecy::ExposeSecret as _;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::{World, record, world};

/// How long anything here may take before the test fails.
const WAIT: Duration = Duration::from_secs(20);
/// What one write transaction of a run changes at most.
const BATCH: usize = 100;
/// Enough for several batches after the two the client waits for.
const HELD: usize = 6 * BATCH;

/// What a task that outlived its client logs once it ended.
const ENDED: &str = "finished after its request went away";

struct Running {
    world: World,
    rule: String,
    transactions: Vec<TransactionId>,
}

/// A rule that matches [`HELD`] transactions, none of them filled yet.
async fn with_much_to_fill() -> Running {
    let world = world().await;
    let account = world.account("Everyday").await;
    let feed = world.feed(&account).await;
    let ids: Vec<String> = (0..HELD).map(|number| format!("t-{number}")).collect();
    let records = ids.iter().map(|id| record(id, -100, "SHOP")).collect();
    world.sync(&feed, records).await;
    let mut transactions = Vec::new();
    for id in &ids {
        transactions.push(world.holding(&feed, id).await);
    }
    let groceries = world.category("Groceries").await;
    let rule = world.filing("SHOP", groceries).await;
    Running {
        world,
        rule,
        transactions,
    }
}

impl Running {
    /// `POST /rules/{rule}/{what}` from a client of its own.
    fn send(&self, what: &str) -> JoinHandle<(StatusCode, Value)> {
        let uri = format!("/api/v1/rules/{}/{what}", self.rule);
        self.world.sent(Method::POST, &uri)
    }

    /// The button `what` on the rule's page, pressed in a browser of its own.
    async fn press(&self, what: &'static str) -> JoinHandle<Reply> {
        let sessions = &self.world.server.sessions;
        let cookie = sessions.create(self.world.alice.member).await.unwrap();
        let mut browser = Browser::new(&self.world.server);
        browser.cookie = Some(cookie.expose_secret().to_owned());
        let page = format!("/rules/{}", self.rule);
        let csrf = browser.get(&page).await.csrf();
        tokio::spawn(async move {
            let form = format!("{page}/{what}");
            browser.post_form(&form, &[("csrf", &csrf)]).await
        })
    }

    async fn batches(&self, action: &str) -> usize {
        self.world.events(action).await.len()
    }

    /// Returns once two batches of `action` are done.
    async fn two_batches(&self, action: &str) {
        tokio::time::timeout(WAIT, async {
            while self.batches(action).await < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    }

    /// Sends `what`, whose batches are audited as `action`, and leaves after two of them.
    async fn leave_after_two_batches(&self, what: &str, action: &str) {
        self.leave(self.send(what), action).await;
    }

    /// Ends the client of `sent` after two batches of `action`.
    async fn leave<T>(&self, sent: JoinHandle<T>, action: &str) {
        self.two_batches(action).await;
        sent.abort();
        assert!(sent.await.is_err(), "the client left before the answer");
    }

    async fn filled(&self) -> usize {
        let mut filled = 0;
        for id in &self.transactions {
            filled += self.world.stored(*id).await.splits.len();
        }
        filled
    }
}

#[tokio::test]
async fn a_run_and_a_taking_back_end_although_their_client_left() {
    let running = with_much_to_fill().await;

    let ended = event_signal(ENDED, "task", "running a rule");
    running.leave_after_two_batches("apply", "rule.apply").await;
    tokio::time::timeout(WAIT, ended.notified()).await.unwrap();
    assert_eq!(running.filled().await, HELD);
    assert_eq!(running.batches("rule.apply").await, HELD / BATCH);

    let ended = event_signal(ENDED, "task", "taking back a rule's work");
    running.leave_after_two_batches("undo", "rule.undo").await;
    tokio::time::timeout(WAIT, ended.notified()).await.unwrap();
    assert_eq!(running.filled().await, 0);
    assert_eq!(running.batches("rule.undo").await, HELD / BATCH);
}

#[tokio::test]
async fn a_run_and_a_taking_back_from_the_rules_page_end_although_the_browser_left() {
    let running = with_much_to_fill().await;

    let ended = event_signal(ENDED, "task", "running a rule");
    let pressed = running.press("apply").await;
    running.leave(pressed, "rule.apply").await;
    tokio::time::timeout(WAIT, ended.notified()).await.unwrap();
    assert_eq!(running.filled().await, HELD);

    let ended = event_signal(ENDED, "task", "taking back a rule's work");
    let pressed = running.press("undo").await;
    running.leave(pressed, "rule.undo").await;
    tokio::time::timeout(WAIT, ended.notified()).await.unwrap();
    assert_eq!(running.filled().await, 0);
}

#[tokio::test]
async fn a_token_ended_after_its_client_left_stops_the_run_at_the_next_batch() {
    let running = with_much_to_fill().await;
    let world = &running.world;
    let ended = event_signal(ENDED, "task", "running a rule");
    running.leave_after_two_batches("apply", "rule.apply").await;

    let tokens = &world.server.agent_tokens;
    let token = tokens.list_own(&world.alice).await.unwrap()[0].id;
    tokens.revoke(&world.alice, token).await.unwrap();
    let done = running.batches("rule.apply").await;

    tokio::time::timeout(WAIT, ended.notified()).await.unwrap();
    assert_eq!(running.batches("rule.apply").await, done);
    assert_eq!(running.filled().await, done * BATCH, "whole batches");
    assert!(done * BATCH < HELD, "it stopped early");
}

/// The server waits for the batch under way and starts no other. What was done stays, so the
/// answer can't say that nothing was, and one that comes after it can.
#[tokio::test]
async fn a_server_told_to_stop_ends_a_run_between_two_batches() {
    let running = with_much_to_fill().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let state = running.world.server.app_state();
    let serving = tokio::spawn(serve_with(state, listener, async {
        let _ = stopped.await;
    }));
    let sent = running.send("apply");
    running.two_batches("rule.apply").await;

    stop.send(()).unwrap();

    let ended = tokio::time::timeout(WAIT, serving).await.unwrap();
    ended.unwrap().unwrap();
    let done = running.batches("rule.apply").await;
    assert!(done * BATCH < HELD, "it stopped early");
    let (status, problem) = tokio::time::timeout(WAIT, sent).await.unwrap().unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["code"], "busy");
    assert_eq!(problem["outcome"], "unknown");
    assert_eq!(running.filled().await, done * BATCH, "whole batches");

    let (status, problem) = running.send("apply").await.unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["outcome"], "not_started");
    assert!(problem["retry_after"].is_u64());
    assert_eq!(running.batches("rule.apply").await, done, "nothing more");
}
