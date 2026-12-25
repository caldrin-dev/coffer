//! What a failed request says of the change it asked for (limits spec §5): `unknown` when the
//! server failed at a change, nothing at all for a read or an ordinary refusal. Where
//! `not_started` is said, the test that it left nothing behind stands beside what is refused:
//! the queue for a connection's place, the sync limits, a late body and a rule's run.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::get;
use coffer_domain::accounts::AccountKind;
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::money::Currency;
use coffer_server::auth::{Check, NewToken};
use coffer_server::http::{AppState, router, router_with_test_routes};
use coffer_server::ledger::accounts::NewAccountInput;
use coffer_server::ledger::categories::{CategoryGroupInput, CategoryInput};
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::browser::{Browser, with_admin};
use coffer_server::testkit::{TEST_PUBLIC_URL, TestServer, session_of, unlimited_areas};
use coffer_store::{AuditFilter, PageRequest};
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use crate::mcp::{Answer, tool};

/// How a person is told, in a problem's `detail` and on the error page.
const IN_WORDS: &str = "Your change may have been made. Look before you try again.";

struct World {
    server: TestServer,
    browser: Browser,
    alice: Actor,
    token: SecretToken,
}

async fn world() -> World {
    let (server, browser, _) = with_admin().await;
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
    let made = server
        .agent_tokens
        .create(&alice, Check::AssumedForTests, new);
    let (_, token) = made.await.unwrap();
    World {
        server,
        browser,
        alice,
        token,
    }
}

impl World {
    /// An account whose name can't be read any more, so whatever lists the accounts fails.
    async fn unreadable_account(&self) {
        let input = NewAccountInput {
            name: "Everyday".into(),
            kind: AccountKind::Checking,
            currency: Currency::parse("USD").unwrap(),
            liquidity: None,
            include_in_net_worth: None,
            include_in_forecast: None,
            belongs_to: None,
            beneficiary: None,
            opening_balance: None,
        };
        let ledger = &self.server.ledger;
        let account = ledger.create_account(&self.alice, input, None).await;
        self.server.corrupt_account_name(account.unwrap().id).await;
    }

    /// The id of a category that can't be read any more.
    async fn unreadable_category(&self) -> String {
        let ledger = self.server.app_state().ledger;
        let group = CategoryGroupInput {
            name: "Home".into(),
            position: None,
        };
        let group = ledger.create_category_group(&self.alice, group, None).await;
        let category = CategoryInput {
            group: group.unwrap().id,
            name: "Repairs".into(),
            kind: coffer_domain::transactions::CategoryKind::Expense,
            position: None,
        };
        let category = ledger.create_category(&self.alice, category, None).await;
        let id = category.unwrap().id.to_string();
        self.server.corrupt_category_name(&id).await;
        id
    }

    async fn call(&self, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
        let bearer = format!("Bearer {}", self.token.expose_secret());
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, bearer)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        answer(router(self.server.app_state()), request).await
    }

    /// How many audit entries say `action`.
    async fn audited(&self, action: &str) -> usize {
        let page = PageRequest {
            after: None,
            limit: 200,
        };
        let every = AuditFilter::default();
        let entries = self.server.store.list_audit(&every, &page).await;
        let entries = entries.unwrap().items;
        entries.iter().filter(|one| one.action == action).count()
    }
}

/// The answer's status, and its body, as text when that isn't JSON.
async fn answer(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (status, body)
}

#[tokio::test]
async fn a_write_the_server_failed_at_says_its_outcome_is_unknown_and_a_read_does_not() {
    let world = world().await;
    let category = world.unreadable_category().await;
    let uri = format!("/api/v1/categories/{category}");

    let (status, write) = world
        .call(Method::PATCH, &uri, json!({"name": "Mending"}))
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(write["code"], "internal");
    assert_eq!(write["outcome"], "unknown");
    assert_eq!(write["detail"], IN_WORDS);

    let (status, read) = world
        .call(Method::GET, "/api/v1/categories", json!({}))
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(read.get("outcome").is_none(), "a read");
    assert!(read.get("detail").is_none(), "a read");
}

/// A `POST` that only asks changes nothing, so sending it again is always right.
#[tokio::test]
async fn a_question_sent_by_post_is_a_read() {
    let world = world().await;
    world.unreadable_account().await;
    let (status, body) = world
        .call(Method::POST, "/api/v1/forecast/what-if", json!({}))
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.get("outcome").is_none());
}

#[tokio::test]
async fn an_ordinary_refusal_of_a_write_says_no_outcome() {
    let world = world().await;
    let nowhere = "/api/v1/categories/01890000-0000-7000-8000-000000000000";
    for (method, uri, body, expected) in [
        (Method::PATCH, nowhere, json!({"name": "x"}), 404),
        (Method::POST, "/api/v1/category-groups", json!({}), 400),
        (Method::PUT, "/api/v1/categories", json!({}), 405),
    ] {
        let (status, body) = world.call(method, uri, body).await;
        assert_eq!(status.as_u16(), expected);
        assert!(body.get("outcome").is_none(), "{expected}");
    }
}

#[tokio::test]
async fn a_tool_that_failed_at_a_change_says_its_outcome_is_unknown_and_a_reading_one_does_not() {
    let world = world().await;
    let category = world.unreadable_category().await;
    let change = json!({"category_id": category, "name": "Mending"});
    let (server, token) = (&world.server, &world.token);

    let Answer::Problem(write) = tool(server, token, "update_category", change).await else {
        panic!("the change fails");
    };
    assert_eq!(write["code"], "internal");
    assert_eq!(write["outcome"], "unknown");
    assert_eq!(write["detail"], IN_WORDS);

    let Answer::Problem(read) = tool(server, token, "list_categories", json!({})).await else {
        panic!("the read fails");
    };
    assert_eq!(read["code"], "internal");
    assert!(read.get("outcome").is_none(), "a read");
}

#[tokio::test]
async fn a_page_that_failed_at_a_change_says_the_change_may_stand() {
    let mut world = world().await;
    let csrf = world.browser.get("/account").await.csrf();
    world.unreadable_account().await;
    let fields = [("csrf", &*csrf), ("name", "lost"), ("scope", "read")];
    let failed = world.browser.submit("/account/tokens", &fields).await;
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(failed.body.contains(IN_WORDS));

    let read = world.browser.get("/account").await;
    assert_eq!(read.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!read.body.contains(IN_WORDS), "a read");
}

async fn panicking() -> &'static str {
    tokio::task::yield_now().await;
    panic!("a scripted panic")
}

#[tokio::test]
async fn a_panic_during_a_change_says_the_change_may_stand() {
    let world = world().await;
    let extra: Router<AppState> = Router::new()
        .route("/api/v1/test-panic", get(panicking).post(panicking))
        .route("/test-panic", get(panicking).post(panicking));
    let app = router_with_test_routes(world.server.app_state(), extra);
    let ask = |method: Method, uri: &str| {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::ORIGIN, TEST_PUBLIC_URL)
            .body(Body::empty())
            .unwrap()
    };

    let post = ask(Method::POST, "/api/v1/test-panic");
    let (status, problem) = answer(app.clone(), post).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(problem["outcome"], "unknown");
    assert_eq!(problem["detail"], IN_WORDS);

    let (status, page) = answer(app.clone(), ask(Method::POST, "/test-panic")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let page = page.as_str().unwrap();
    assert!(page.contains(IN_WORDS));
    assert!(!page.contains("Please try again"));

    let (_, page) = answer(app, ask(Method::GET, "/test-panic")).await;
    let page = page.as_str().unwrap();
    assert!(page.contains("Please try again"));
    assert!(!page.contains(IN_WORDS));
}

/// Its secret could only be shown on a page that can't be drawn, so it isn't made.
#[tokio::test]
async fn a_token_is_not_created_when_its_page_cannot_be_drawn() {
    let mut world = world().await;
    let csrf = world.browser.get("/account").await.csrf();
    world.unreadable_account().await;
    let before = world.audited("token.create").await;

    let fields = [("csrf", &*csrf), ("name", "lost"), ("scope", "read")];
    let refused = world.browser.submit("/account/tokens", &fields).await;

    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(refused.body.contains(IN_WORDS), "the error page says so");
    let tokens = world.server.agent_tokens.list_own(&world.alice).await;
    assert_eq!(tokens.unwrap().len(), 1, "the one the test began with");
    assert_eq!(world.audited("token.create").await, before);
}

#[tokio::test]
async fn a_re_enroll_link_is_not_created_when_its_page_cannot_be_drawn() {
    let mut world = world().await;
    let csrf = world.browser.get("/account").await.csrf();
    world.unreadable_account().await;
    // The link the first admin set up with is one already.
    let before = world.audited("invite.create").await;

    let path = format!("/admin/members/{}/reenroll", world.alice.member);
    let refused = world.browser.submit(&path, &[("csrf", &csrf)]).await;

    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
    let invites = world.server.identity.list_pending_invites(&world.alice);
    assert_eq!(invites.await.unwrap().len(), 0);
    assert_eq!(world.audited("invite.create").await, before);
}

#[tokio::test]
async fn an_invite_is_not_created_when_its_page_cannot_be_drawn() {
    let mut world = world().await;
    let csrf = world.browser.get("/account").await.csrf();
    let fields = [
        ("csrf", &*csrf),
        ("role", "member"),
        ("display_name", "Bob"),
    ];
    let made = world.browser.submit("/admin/invites", &fields).await;
    assert_eq!(made.status, StatusCode::OK);
    assert!(made.body.contains("id=\"new-link\""));
    assert!(made.body.contains("(Bob)"), "listed beside its link");
    let before = world.audited("invite.create").await;
    world.server.corrupt_invite_roles().await;

    let refused = world.browser.submit("/admin/invites", &fields).await;

    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(world.audited("invite.create").await, before);
}

#[tokio::test]
async fn a_new_token_is_listed_on_the_page_that_shows_its_secret() {
    let mut world = world().await;
    let csrf = world.browser.get("/account").await.csrf();
    let fields = [("csrf", &*csrf), ("name", "fresh"), ("scope", "read")];
    let made = world.browser.submit("/account/tokens", &fields).await;
    assert_eq!(made.status, StatusCode::OK);
    assert!(made.body.contains("id=\"new-token\""));
    let listed = made.body.matches("item-title\">fresh<").count();
    assert_eq!(listed, 1);
    let list = world.browser.get("/account").await;
    let revoke = |body: &str| body.matches("/revoke\"").count();
    assert_eq!(
        revoke(&made.body),
        revoke(&list.body),
        "as a reload lists it"
    );
}
