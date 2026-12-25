//! Bodies on their way, late ones included, and what the log says of the refused.

use std::pin::pin;
use std::time::Duration;

use axum::Router;
use axum::http::{Method, header};
use coffer_domain::identity::{Role, Scope, TokenName, Via};
use coffer_domain::ids::AgentTokenId;
use coffer_store::Credential;
use secrecy::ExposeSecret as _;
use tower::ServiceExt as _;

use super::*;
use crate::auth::{Check, NewToken};
use crate::http::busy::log_now_and_then;
use crate::http::{BODY_TIME, router_within};
use crate::places::Limits;
use crate::secrets::{SecretToken, TokenKind, mint};
use crate::testkit::{TestServer, captured_log_text, session_of, unlimited_areas};

const GROUPS: &str = "/api/v1/category-groups";

/// A body whose end never comes.
struct Endless;

impl HttpBody for Endless {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Poll::Pending
    }
}

/// A token of an admin's that writes, used once.
async fn token(server: &TestServer) -> (AgentTokenId, SecretToken) {
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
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
    let made = server
        .agent_tokens
        .create(&alice, Check::AssumedForTests, new);
    let (record, token) = made.await.unwrap();
    (record.id, token)
}

async fn status(app: Router, token: &SecretToken, uri: &str, body: Body) -> StatusCode {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::HOST, "coffer.test")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", token.expose_secret()),
        );
    app.oneshot(request.body(body).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn a_late_body_is_counted_among_the_refused_and_a_strangers_is_not() {
    let server = TestServer::new().await;
    let (id, good) = token(&server).await;
    let app = router_within(server.app_state(), Duration::from_millis(50));
    for uri in [GROUPS, "/mcp"] {
        let late = status(app.clone(), &good, uri, Body::new(Endless)).await;
        assert_eq!(late, StatusCode::REQUEST_TIMEOUT, "{uri}");
        let refused = server.places.take_refused().unwrap();
        assert_eq!(refused.late_body, 1, "{uri}");
        assert_eq!((refused.too_many, refused.no_place), (0, 0), "{uri}");
        assert_eq!(refused.most, Some((Credential::Agent(id), 1)), "{uri}");
        assert_eq!(server.places.credentials(), 0, "{uri}");
    }
    let stranger = mint(TokenKind::Agent);
    let refused = status(app, &stranger, GROUPS, Body::new(Endless)).await;
    assert_eq!(refused, StatusCode::UNAUTHORIZED);
    assert_eq!(server.places.take_refused(), None);
}

#[tokio::test]
async fn a_body_on_its_way_has_an_entry_and_keeps_nobody_from_running() {
    let mut server = TestServer::new().await;
    let (id, token) = token(&server).await;
    let one = Limits {
        running: 1,
        ..Limits::default()
    };
    server.places = Arc::new(Places::new(one));
    let app = router_within(server.app_state(), BODY_TIME);
    let mut slow = pin!(status(app.clone(), &token, GROUPS, Body::new(Endless)));
    let quick = async {
        while server.places.entered(Credential::Agent(id)) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        status(app, &token, GROUPS, Body::from(r#"{"name": "Home"}"#)).await
    };
    let answered = tokio::select! {
        biased;
        answered = quick => answered,
        _ = &mut slow => panic!("the body never ends"),
    };
    assert_eq!(answered, StatusCode::CREATED);
}

/// The lines about the refused in which `id` was refused most.
fn lines_of(id: AgentTokenId) -> Vec<String> {
    let log = captured_log_text();
    let of_it =
        |line: &&str| line.contains("requests were refused") && line.contains(&id.to_string());
    log.lines().filter(of_it).map(str::to_owned).collect()
}

#[tokio::test]
async fn the_log_says_every_five_minutes_at_most_who_was_refused_most_by_id() {
    let server = TestServer::new().await;
    let places = Arc::new(Places::new(Limits {
        entries: 0,
        ..Limits::default()
    }));
    let (most, other) = (AgentTokenId::new(), AgentTokenId::new());
    let refuse = |id| assert!(places.enter(Credential::Agent(id)).is_err());
    // From here nothing waits for the database, so time passes at once.
    tokio::time::pause();
    let mut logging = pin!(log_now_and_then(&server.store, &places));
    let mut pass = async |seconds| {
        let time = Duration::from_secs(seconds);
        assert!(tokio::time::timeout(time, &mut logging).await.is_err());
    };

    for id in [most, other, most] {
        refuse(id);
    }
    pass(299).await;
    assert_eq!(lines_of(most), [""; 0], "too soon");
    pass(2).await;
    let line = format!(
        "WARN requests were refused to keep coffer quick for the others too_many_at_once=3 \
         no_place_in_time=0 late_bodies=0 most_refused_kind=\"token\" most_refused=\"{most}\" \
         most_refused_times=2"
    );
    assert_eq!(lines_of(most), [line]);
    assert_eq!(lines_of(other), [""; 0]);

    // Then again only for what was refused since.
    pass(300).await;
    refuse(most);
    pass(298).await;
    assert_eq!(lines_of(most).len(), 1);
    pass(2).await;
    assert_eq!(lines_of(most).len(), 2);
}
