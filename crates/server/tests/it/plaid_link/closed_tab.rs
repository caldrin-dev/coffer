//! A tab closed, or a server told to stop, once Plaid was asked for something: what Plaid did is
//! recorded here, or given up there. The write lock is held meanwhile, so the request goes away
//! between Plaid's answer and what coffer writes of it.

use std::time::Duration;

use super::{
    ACCESS_TOKEN, EXCHANGE_URL, PUBLIC_TOKEN, PUBLIC_TOKEN_EXCHANGE, World, confirm_path, world,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::identity::Via;
use coffer_domain::sync::SyncTrigger;
use coffer_server::cli::serve_with;
use coffer_server::testkit::browser::Browser;
use coffer_server::testkit::{TEST_PUBLIC_URL, capture_logs, captured_log_text};
use coffer_store::ConnectionStatus;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const ITEM_REMOVE: &str = "/item/remove";

/// How long a test waits for what must happen before failing.
const WAIT: Duration = Duration::from_secs(10);

/// How long a tab whose request only waits for the write lock stays open.
const OPEN_FOR: Duration = Duration::from_secs(1);

/// Waits until `check` holds; `false` if it doesn't within [`WAIT`].
async fn eventually(mut check: impl AsyncFnMut() -> bool) -> bool {
    tokio::time::timeout(WAIT, async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

fn exchange_body() -> Value {
    json!({ "label": "Joint", "public_token": PUBLIC_TOKEN })
}

impl World {
    fn answer_exchange(&self) {
        self.script.reply(
            PUBLIC_TOKEN_EXCHANGE,
            StatusCode::OK,
            json!({ "access_token": ACCESS_TOKEN, "item_id": "item-1" }).to_string(),
        );
    }

    fn answer_removal(&self) {
        self.script.reply(ITEM_REMOVE, StatusCode::OK, "{}");
    }

    /// Sends `request` from a tab that closes once Plaid was asked for `path`.
    async fn close_once_asked(&self, request: Request<Body>, path: &str) {
        let mut tab = Browser::new(&self.server);
        let open = tokio::spawn(async move { tab.send(request).await });
        assert!(
            eventually(async || !self.script.seen(path).is_empty()).await,
            "Plaid was asked"
        );
        open.abort();
        assert!(open.await.is_err(), "the tab closed before the answer");
    }

    async fn exchange_request(&mut self) -> Request<Body> {
        let csrf = World::csrf(&mut self.admin).await;
        self.admin
            .builder(Method::POST, EXCHANGE_URL)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, TEST_PUBLIC_URL)
            .header("X-CSRF-Token", csrf)
            .body(Body::from(exchange_body().to_string()))
            .unwrap()
    }

    /// Asserts that the one connection holds the access token and has its first sync queued.
    async fn assert_saved(&self) {
        let connections = self.server.store.list_connections().await.unwrap();
        assert_eq!(connections.len(), 1, "one connection");
        let connection = &connections[0];
        assert_eq!(connection.status, ConnectionStatus::Active);
        let opened = self
            .server
            .vault
            .open(
                connection.id,
                &connection.credentials.clone().unwrap().into(),
            )
            .unwrap();
        assert!(
            opened.expose_secret().contains(ACCESS_TOKEN),
            "the access token is stored"
        );
        let runs = self.runs(connection.id).await;
        assert_eq!(runs.len(), 1, "a sync is queued");
        assert_eq!(runs[0].trigger, SyncTrigger::Initial);
    }
}

#[tokio::test]
async fn an_item_exchanged_for_a_closed_tab_is_saved() {
    let mut world = world().await;
    world.answer_exchange();
    let request = world.exchange_request().await;
    let lock = world.server.store.begin().await.unwrap();
    world.close_once_asked(request, PUBLIC_TOKEN_EXCHANGE).await;
    drop(lock);

    assert!(
        eventually(async || !world
            .server
            .store
            .list_connections()
            .await
            .unwrap()
            .is_empty())
        .await,
        "the connection is saved"
    );
    world.assert_saved().await;
    assert!(world.script.seen(ITEM_REMOVE).is_empty(), "and kept");
}

#[tokio::test]
async fn an_item_exchanged_for_a_closed_tab_is_removed_when_the_session_ended() {
    let mut world = world().await;
    world.answer_exchange();
    world.answer_removal();
    let request = world.exchange_request().await;
    let Via::Session(session) = world.alice.via else {
        panic!("alice signed in with a session");
    };
    let mut lock = world.server.store.begin().await.unwrap();
    world.close_once_asked(request, PUBLIC_TOKEN_EXCHANGE).await;
    lock.delete_session(session).await.unwrap();
    lock.commit().await.unwrap();

    assert!(
        eventually(async || !world.script.seen(ITEM_REMOVE).is_empty()).await,
        "the Item is removed at Plaid"
    );
    assert!(
        world.script.seen(ITEM_REMOVE)[0]["access_token"] == ACCESS_TOKEN,
        "with the token it was exchanged for"
    );
    let connections = world.server.store.list_connections().await.unwrap();
    assert!(connections.is_empty(), "nothing is saved");
}

#[tokio::test]
async fn a_new_login_confirmed_by_a_closed_tab_is_recorded() {
    let mut world = world().await;
    let id = world.needing_login().await;
    let csrf = World::csrf(&mut world.admin).await;
    let (path, body) = (confirm_path(id), json!({}));
    let lock = world.server.store.begin().await.unwrap();
    capture_logs();
    let confirming = world
        .admin
        .post_json_with(&path, Some(TEST_PUBLIC_URL), Some(&csrf), &body);
    // Only this test confirms a login, so the line is its own.
    let started = eventually(async || {
        captured_log_text().lines().any(|line| {
            line.contains("goes on whether or not its request does")
                && line.contains("confirming a new login")
        })
    });
    tokio::select! {
        biased;
        _ = confirming => panic!("it waits for the write lock"),
        started = started => assert!(started, "the work goes on by itself"),
    }
    drop(lock);

    assert!(
        eventually(async || {
            let stored = world.server.store.get_connection(id).await.unwrap();
            stored.status == ConnectionStatus::Active
        })
        .await,
        "the connection is active again"
    );
}

#[tokio::test]
async fn an_item_removed_for_a_closed_tab_is_removed_here_too() {
    let mut world = world().await;
    let id = world.seeded().await;
    world.answer_removal();
    let csrf = World::csrf(&mut world.admin).await;
    let request = world
        .admin
        .builder(Method::POST, &format!("/connections/{id}/remove"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ORIGIN, TEST_PUBLIC_URL)
        .body(Body::from(format!("csrf={csrf}")))
        .unwrap();
    let lock = world.server.store.begin().await.unwrap();
    world.close_once_asked(request, ITEM_REMOVE).await;
    drop(lock);

    assert!(
        eventually(async || {
            let stored = world.server.store.get_connection(id).await.unwrap();
            stored.status == ConnectionStatus::Removed && stored.credentials.is_none()
        })
        .await,
        "the removal is saved"
    );
}

/// Over a real socket: the client is gone, so nothing but the work itself keeps the server.
#[tokio::test]
async fn a_server_told_to_stop_saves_the_exchanged_item_first() {
    let mut world = world().await;
    world.answer_exchange();
    let csrf = World::csrf(&mut world.admin).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let mut serving = tokio::spawn(serve_with(world.server.app_state(), listener, async {
        let _ = stopped.await;
    }));
    // Answered once the server has written what it writes before it serves, which needs the lock.
    let mut first = TcpStream::connect(address).await.unwrap();
    first
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    first.read_to_end(&mut Vec::new()).await.unwrap();
    let mut client = TcpStream::connect(address).await.unwrap();
    let body = exchange_body().to_string();
    let cookie = world.admin.cookie.clone().unwrap();
    let request = format!(
        "POST {EXCHANGE_URL} HTTP/1.1\r\nHost: localhost\r\nOrigin: {TEST_PUBLIC_URL}\r\n\
         Cookie: coffer_session={cookie}\r\nX-CSRF-Token: {csrf}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let lock = world.server.store.begin().await.unwrap();
    client.write_all(request.as_bytes()).await.unwrap();
    assert!(
        eventually(async || !world.script.seen(PUBLIC_TOKEN_EXCHANGE).is_empty()).await,
        "Plaid was asked"
    );
    drop(client);
    stop.send(()).unwrap();
    assert!(
        tokio::time::timeout(OPEN_FOR, &mut serving).await.is_err(),
        "the server waits for the Item to be saved"
    );
    drop(lock);
    tokio::time::timeout(WAIT, serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    world.assert_saved().await;
}
