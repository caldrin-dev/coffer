//! What a client that says nothing, or says it a byte at a time, can hold of the running server,
//! over real sockets and under limits short enough to wait for.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::net::SocketAddr;
use std::time::Duration;

use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_server::auth::{Check, NewToken};
use coffer_server::cli::{CliError, serve_within};
use coffer_server::listener::Limits;
use coffer_server::testkit::browser::with_admin;
use coffer_server::testkit::{TEST_PUBLIC_URL, TestServer, session_of, unlimited_areas};
use secrecy::ExposeSecret as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tracing::instrument::WithSubscriber as _;
use tracing::subscriber::DefaultGuard;

use crate::serve::Captured;

/// How long anything here may take before the test fails.
const WAIT: Duration = Duration::from_secs(10);

/// A limit short enough to wait for.
const SHORT: Duration = Duration::from_millis(200);

const HEALTH: &[u8] = b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n";

/// Says that nothing else can be asked on the connection.
const CLOSE: &str = "\r\nconnection: close\r\n";

struct Running {
    address: SocketAddr,
    log: Captured,
    stop: oneshot::Sender<()>,
    serving: JoinHandle<Result<(), CliError>>,
}

impl Running {
    async fn start(server: &TestServer, limits: Limits) -> Self {
        let log = Captured::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.clone())
            .with_ansi(false)
            .finish();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let shutdown = async {
            let _ = stopped.await;
        };
        let serving = tokio::spawn(
            serve_within(server.app_state(), listener, shutdown, limits)
                .with_subscriber(subscriber),
        );
        Self {
            address,
            log,
            stop,
            serving,
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(self.address).await.unwrap()
    }

    /// A connection that was answered once and is kept open.
    async fn idle(&self) -> TcpStream {
        let mut client = self.connect().await;
        client.write_all(HEALTH).await.unwrap();
        assert_eq!(status(&mut client).await, "200");
        client
    }

    async fn stops(self) {
        self.stop.send(()).unwrap();
        timeout(WAIT, self.serving)
            .await
            .expect("the server stops")
            .unwrap()
            .unwrap();
    }
}

/// The status of the next answer on `client`.
async fn status(client: &mut TcpStream) -> String {
    let mut start = [0; 12];
    timeout(WAIT, client.read_exact(&mut start))
        .await
        .expect("an answer comes")
        .unwrap();
    String::from_utf8(start[9..].to_vec()).unwrap()
}

/// Everything `client` gets until the server closes it. A reset after the answer counts as
/// closing: the server doesn't read what is still sent.
async fn until_closed(client: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
    let mut got = Vec::new();
    timeout(WAIT, async {
        while let Ok(1..) = client.read_buf(&mut got).await {}
    })
    .await
    .expect("the server closes the connection");
    String::from_utf8(got).unwrap()
}

/// A token of the only member's that may write everything.
async fn writing_token(server: &TestServer) -> String {
    let member = server.store.list_members().await.unwrap()[0].id;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(session_of(member)),
    };
    let new = NewToken {
        name: TokenName::parse("planner").unwrap(),
        scope: Scope::Write,
        lifetime: None,
        grants: Vec::new(),
        areas: unlimited_areas(Scope::Write),
    };
    let (_, token) = server
        .agent_tokens
        .create(&alice, Check::AssumedForTests, new)
        .await
        .unwrap();
    token.expose_secret().to_owned()
}

const NEW_ACCOUNT: &str = r#"{"name":"Cash","kind":"checking","currency":"EUR"}"#;

#[tokio::test]
async fn silence_ends_a_connection() {
    let server = TestServer::new().await;
    let limits = Limits {
        silence: SHORT,
        ..Limits::default()
    };
    let running = Running::start(&server, limits).await;
    for (case, sent) in [
        ("before the head", &b""[..]),
        ("in the middle of the head", &HEALTH[..30]),
        ("after an answer", HEALTH),
    ] {
        let mut client = running.connect().await;
        client.write_all(sent).await.unwrap();
        let answered = until_closed(&mut client).await.starts_with("HTTP/1.1 200");
        assert_eq!(answered, sent == HEALTH, "{case}");
    }
    running.stops().await;
}

#[tokio::test]
async fn a_connection_past_the_limit_waits_for_one_to_end() {
    let server = TestServer::new().await;
    let limits = Limits {
        connections: 2,
        ..Limits::default()
    };
    let running = Running::start(&server, limits).await;
    let first = running.idle().await;
    let _second = running.idle().await;

    let mut third = running.connect().await;
    third.write_all(HEALTH).await.unwrap();
    let mut answer = [0; 12];
    assert!(
        timeout(SHORT, third.read_exact(&mut answer)).await.is_err(),
        "the third waits"
    );
    let log = running.log.text();
    assert_eq!(log.matches("every connection").count(), 1);
    assert!(log.contains("WARN"));

    drop(first);
    assert_eq!(status(&mut third).await, "200");
    running.stops().await;
}

/// The write lock held elsewhere keeps the request waiting, with no byte moving meanwhile.
#[tokio::test]
async fn a_request_that_takes_long_is_not_silence() {
    let (server, _, _) = with_admin().await;
    let token = writing_token(&server).await;
    let limits = Limits {
        silence: SHORT,
        body: SHORT,
        ..Limits::default()
    };
    let running = Running::start(&server, limits).await;
    // Answered once the server has written what it writes before it serves.
    drop(running.idle().await);
    let lock = server.store.begin().await.unwrap();
    let mut client = running.connect().await;
    asks_for_an_account(&mut client, &token).await;
    let mut answer = [0; 12];
    assert!(
        timeout(3 * SHORT, client.read_exact(&mut answer))
            .await
            .is_err(),
        "the request waits"
    );
    drop(lock);
    let answer = until_closed(&mut client).await;
    assert!(answer.starts_with("HTTP/1.1 201"));
    assert!(answer.ends_with('}'), "the whole answer");
    assert_eq!(accounts(&server).await, 1);
    running.stops().await;
}

/// What every task of this thread logs until the guard is dropped. The connections are tasks of
/// their own, which the subscriber of [`Running`] doesn't see.
fn log_of_every_task() -> (Captured, DefaultGuard) {
    let log = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(log.clone())
        .with_ansi(false)
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

/// Sends a whole request for a new account while the write lock is held, and waits until the
/// server works on it: until it gave up recording the token's use, which comes first.
/// The writers in line wouldn't say it, since the background jobs are among them.
async fn asks_for_an_account(client: &mut TcpStream, token: &str) {
    let (log, _logging) = log_of_every_task();
    let request = format!(
        "POST /api/v1/accounts HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{NEW_ACCOUNT}",
        NEW_ACCOUNT.len()
    );
    client.write_all(request.as_bytes()).await.unwrap();
    timeout(WAIT, async {
        while !log.text().contains("a write kept token use") {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the request is worked on");
}

async fn accounts(server: &TestServer) -> usize {
    let every = coffer_domain::policy::AccountScope::All;
    let accounts = server.store.list_accounts(&every, true).await.unwrap();
    accounts.len()
}

/// Sends `head` with `body`, whole but for the spaces that follow it one at a time up to the
/// length declared, and returns the answer.
async fn trickle(running: &Running, head: &str, body: &str) -> String {
    let (mut read, mut write) = running.connect().await.into_split();
    let head = format!("{head}Host: localhost\r\nContent-Length: 1000\r\n\r\n{body}");
    write.write_all(head.as_bytes()).await.unwrap();
    let sending = tokio::spawn(async move {
        while write.write_all(b" ").await.is_ok() {
            sleep(SHORT / 10).await;
        }
    });
    let answer = until_closed(&mut read).await;
    sending.abort();
    answer
}

#[tokio::test]
async fn a_body_that_trickles_is_refused_and_changes_nothing() {
    let (server, mut browser, _) = with_admin().await;
    let token = writing_token(&server).await;
    let csrf = browser.get("/account").await.csrf();
    let limits = Limits {
        body: SHORT,
        ..Limits::default()
    };
    let running = Running::start(&server, limits).await;
    let bearer = format!("Authorization: Bearer {token}\r\nContent-Type: application/json\r\n");
    let cookie = format!(
        "Cookie: coffer_session={}\r\nOrigin: {TEST_PUBLIC_URL}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n",
        browser.cookie.as_ref().unwrap()
    );
    let mcp = format!("{bearer}Accept: application/json, text/event-stream\r\n");
    let tool = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let form = format!("csrf={csrf}&name=Kept");
    // As the page's script asks for a passkey challenge.
    let script = format!(
        "Origin: {TEST_PUBLIC_URL}\r\nAccept: application/json\r\n\
         Content-Type: application/json\r\n"
    );
    let categories = server.store.list_categories().await.unwrap();
    let problem = r#""code":"request_timeout""#;
    for (path, headers, body, says) in [
        ("/api/v1/accounts", &bearer, NEW_ACCOUNT, problem),
        ("/mcp", &mcp, tool, problem),
        ("/category-groups", &cookie, &form, "<!DOCTYPE html>"),
        (
            "/auth/login/begin",
            &script,
            r#"{"username":"alice"}"#,
            r#"{"detail":"#,
        ),
    ] {
        let head = format!("POST {path} HTTP/1.1\r\n{headers}");
        let answer = trickle(&running, &head, body).await;
        assert!(answer.starts_with("HTTP/1.1 408"), "{path}");
        assert!(answer.contains("Nothing was done"), "{path}");
        assert!(answer.contains(says), "{path}");
        assert!(answer.contains(CLOSE), "{path}");
    }
    let groups = server.store.list_categories().await.unwrap().len();
    assert_eq!(groups, categories.len(), "no group was made");
    assert_eq!(accounts(&server).await, 0, "no account was made");

    let report = format!(
        "POST /browser-reports HTTP/1.1\r\nOrigin: {TEST_PUBLIC_URL}\r\n\
         Content-Type: application/json\r\n"
    );
    let answer = trickle(&running, &report, "{}").await;
    assert!(answer.starts_with("HTTP/1.1 204"), "a report's one answer");
    assert!(answer.contains(CLOSE), "a report");

    // Refused for its credential, which its body isn't waited for.
    let stranger = "POST /api/v1/accounts HTTP/1.1\r\nContent-Type: application/json\r\n";
    let answer = trickle(&running, stranger, NEW_ACCOUNT).await;
    assert!(answer.starts_with("HTTP/1.1 401"), "a stranger");
    running.stops().await;
}

/// Its key was never reserved either, so the same request sent whole is the first one.
#[tokio::test]
async fn a_late_body_says_it_was_not_started_and_the_same_request_then_works() {
    let (server, _, _) = with_admin().await;
    let token = writing_token(&server).await;
    let limits = Limits {
        body: SHORT,
        ..Limits::default()
    };
    let running = Running::start(&server, limits).await;
    let head = format!(
        "POST /api/v1/accounts HTTP/1.1\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nIdempotency-Key: once\r\n"
    );
    let answer = trickle(&running, &head, NEW_ACCOUNT).await;
    assert!(answer.starts_with("HTTP/1.1 408"));
    assert!(answer.contains(r#""outcome":"not_started""#));
    assert_eq!(accounts(&server).await, 0);

    let mut client = running.connect().await;
    let whole = format!(
        "{head}Host: localhost\r\nContent-Length: {}\r\n\r\n{NEW_ACCOUNT}",
        NEW_ACCOUNT.len()
    );
    client.write_all(whole.as_bytes()).await.unwrap();
    assert_eq!(status(&mut client).await, "201");
    assert_eq!(accounts(&server).await, 1);
    drop(client);
    running.stops().await;
}

#[tokio::test]
async fn a_late_mcp_body_is_not_logged_as_a_failure() {
    let (server, _, _) = with_admin().await;
    let token = writing_token(&server).await;
    let (log, _logging) = log_of_every_task();
    let limits = Limits {
        body: SHORT,
        ..Limits::default()
    };
    let running = Running::start(&server, limits).await;
    let head = format!(
        "POST /mcp HTTP/1.1\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n"
    );
    let answer = trickle(&running, &head, "{}").await;
    assert!(answer.starts_with("HTTP/1.1 408"));
    assert!(!log.text().contains("WARN"), "the client was late");
    running.stops().await;
}

/// A write that waits and half a head: the write is made and answered, the other ends at once.
#[tokio::test]
async fn stopping_lets_a_write_finish_and_ends_half_a_head() {
    let (server, _, _) = with_admin().await;
    let token = writing_token(&server).await;
    let running = Running::start(&server, Limits::default()).await;
    // Answered once the server has written what it writes before it serves.
    drop(running.idle().await);
    let lock = server.store.begin().await.unwrap();
    let mut half = running.connect().await;
    half.write_all(&HEALTH[..30]).await.unwrap();
    let mut writing = running.connect().await;
    asks_for_an_account(&mut writing, &token).await;

    let Running { stop, serving, .. } = running;
    stop.send(()).unwrap();
    assert_eq!(until_closed(&mut half).await, "", "half a head");
    assert!(!serving.is_finished(), "a write still waits");
    drop(lock);
    let answer = until_closed(&mut writing).await;
    assert!(answer.starts_with("HTTP/1.1 201"));
    assert!(answer.ends_with('}'), "the whole answer");
    assert_eq!(accounts(&server).await, 1);
    let result = timeout(WAIT, serving).await.expect("the server stops");
    result.unwrap().unwrap();
}

/// With every place taken, one connection idle and another waiting to be accepted.
#[tokio::test]
async fn stopping_does_not_wait_for_idle_connections() {
    let server = TestServer::new().await;
    let limits = Limits {
        connections: 1,
        ..Limits::default()
    };
    let running = Running::start(&server, limits).await;
    let mut idle = running.idle().await;
    let _waiting = running.connect().await;
    running.stops().await;
    until_closed(&mut idle).await;
}
