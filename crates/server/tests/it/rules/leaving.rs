//! A run, or a taking back, whose client goes away or whose server is told to stop (limits spec
//! §5): it goes on to its end without the client, still asks before each batch whether the actor
//! may, and ends between two batches when the server stops. One refused after a batch says its
//! outcome is unknown, one refused before the first says none.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use coffer_domain::identity::Scope;
use coffer_domain::ids::TransactionId;
use coffer_domain::policy::{AccountLevel, GrantTarget, TokenGrant};
use coffer_server::cli::serve_with;
use coffer_server::testkit::browser::{Browser, Reply};
use coffer_server::testkit::event_signal;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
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
        self.press_as(cookie.expose_secret(), what).await
    }

    /// The same, in the browser signed in with `cookie`.
    async fn press_as(&self, cookie: &str, what: &'static str) -> JoinHandle<Reply> {
        let mut browser = Browser::new(&self.world.server);
        browser.cookie = Some(cookie.to_owned());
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

/// Revokes the write token, which is the only one.
async fn revoke(world: &World) {
    let tokens = &world.server.agent_tokens;
    let token = tokens.list_own(&world.alice).await.unwrap()[0].id;
    tokens.revoke(&world.alice, token).await.unwrap();
}

/// The answer of a run or a taking back that committed batches before it was refused.
async fn says_partly_done(sent: JoinHandle<(StatusCode, Value)>, refused: StatusCode) {
    let (status, problem) = tokio::time::timeout(WAIT, sent).await.unwrap().unwrap();
    assert_eq!(status, refused);
    assert_eq!(problem["outcome"], "unknown");
    let detail = problem["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("may have been made"), "said in words");
}

#[tokio::test]
async fn a_run_refused_after_a_batch_says_its_outcome_is_unknown() {
    let running = with_much_to_fill().await;
    let sent = running.send("apply");
    running.two_batches("rule.apply").await;

    revoke(&running.world).await;

    says_partly_done(sent, StatusCode::UNAUTHORIZED).await;
    assert!(running.filled().await < HELD, "it stopped early");
}

#[tokio::test]
async fn a_taking_back_refused_after_a_batch_says_its_outcome_is_unknown() {
    let running = with_much_to_fill().await;
    let world = &running.world;
    world.run(&running.rule).await;
    let sent = running.send("undo");
    running.two_batches("rule.undo").await;

    revoke(world).await;

    says_partly_done(sent, StatusCode::UNAUTHORIZED).await;
    assert!(running.filled().await > 0, "it stopped early");
}

/// The rule goes while its work is taken back by a token that may write to its account only,
/// which can't be told of a deleted rule.
#[tokio::test]
async fn a_taking_back_of_a_rule_deleted_meanwhile_says_its_outcome_is_unknown() {
    let running = with_much_to_fill().await;
    let world = &running.world;
    let account = world.stored(running.transactions[0]).await.account;
    let uri = format!("/api/v1/rules/{}", running.rule);
    let narrowed = Some(json!({ "account": account }));
    let (status, _) = world
        .call(Method::PATCH, &uri, &world.write, narrowed)
        .await;
    assert_eq!(status, StatusCode::OK);
    world.run(&running.rule).await;
    let grant = TokenGrant {
        target: GrantTarget::Account(account),
        level: AccountLevel::Write,
    };
    let token = world.token(Scope::Write, vec![grant]).await;
    let sent = world.sent_with(&token, Method::POST, &format!("{uri}/undo"));
    running.two_batches("rule.undo").await;

    let (status, _) = world.call(Method::DELETE, &uri, &world.write, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    says_partly_done(sent, StatusCode::NOT_FOUND).await;
    assert!(running.filled().await > 0, "it stopped early");
}

/// Nothing was committed, so the refusal is an ordinary one: no `outcome`.
#[tokio::test]
async fn a_refusal_before_the_first_batch_says_no_outcome() {
    let running = with_much_to_fill().await;
    let world = &running.world;
    let reading = world.token(Scope::Read, Vec::new()).await;
    for what in ["apply", "undo"] {
        let uri = format!("/api/v1/rules/{}/{what}", running.rule);
        let (status, problem) = world.call(Method::POST, &uri, &reading, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(problem.get("outcome").is_none());
    }

    let mut taken = world.ledger.take_rule_places().await;
    let asks = event_signal("a rule asks for a place to work in", "rule", &running.rule);
    let sent = running.send("apply");
    tokio::time::timeout(WAIT, asks.notified()).await.unwrap();
    // Both tokens: the run was sent with the write one.
    let tokens = &world.server.agent_tokens;
    for token in tokens.list_own(&world.alice).await.unwrap() {
        tokens.revoke(&world.alice, token.id).await.unwrap();
    }
    taken.free_one();

    let (status, problem) = tokio::time::timeout(WAIT, sent).await.unwrap().unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(problem.get("outcome").is_none());
    assert_eq!(running.filled().await, 0);
}

/// A person signed out partway is told in words, not sent to sign in without one.
#[tokio::test]
async fn a_rules_page_refused_after_a_batch_says_the_change_may_have_been_made() {
    let running = with_much_to_fill().await;
    let sessions = &running.world.server.sessions;
    for (what, action) in [("apply", "rule.apply"), ("undo", "rule.undo")] {
        if what == "undo" {
            running.world.run(&running.rule).await;
        }
        let cookie = sessions.create(running.world.alice.member).await.unwrap();
        let pressed = running.press_as(cookie.expose_secret(), what).await;
        running.two_batches(action).await;

        sessions.logout(cookie.expose_secret()).await.unwrap();

        let reply = tokio::time::timeout(WAIT, pressed).await.unwrap().unwrap();
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{what}");
        assert!(reply.body.contains("may have been made"), "{what}");
    }
}
