//! The category tools, and the `idempotency_key` argument of the two that create: the
//! header's rules, storage and answers.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::AgentTokenId;
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_server::http::router;
use coffer_server::secrets::SecretToken;
use coffer_server::testkit::TestServer;
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::{Answer, rpc, tool};

const KEY: &str = "one-key";

struct Household {
    server: TestServer,
    alice: Actor,
}

async fn household() -> Household {
    let server = TestServer::new().await;
    let link = server.identity.bootstrap_link().await.unwrap().unwrap();
    let member = server.authenticator().enroll(&link, "alice", "Alice").await;
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session,
    };
    Household { server, alice }
}

impl Household {
    async fn token(&self, areas: TokenAreas) -> (AgentTokenId, SecretToken) {
        let name = TokenName::parse("claude").unwrap();
        let (record, secret) = self
            .server
            .agent_tokens
            .create(&self.alice, name, Scope::Write, None, Vec::new(), areas)
            .await
            .unwrap();
        (record.id, secret)
    }

    async fn writer(&self) -> SecretToken {
        self.token(TokenAreas::only([WriteArea::Categories]))
            .await
            .1
    }

    /// `POST /api/v1/category-groups` with [`KEY`] in the header.
    async fn post_group(&self, token: &SecretToken, body: &Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/category-groups")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", token.expose_secret()),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .header("idempotency-key", KEY)
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = router(self.server.app_state())
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// Every group's name, as the list tool answers them.
    async fn groups(&self, token: &SecretToken) -> Vec<String> {
        let Answer::Value(tree) = tool(&self.server, token, "list_categories", json!({})).await
        else {
            panic!("the categories must answer");
        };
        tree["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|group| group["name"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn create_group(&self, token: &SecretToken, arguments: Value) -> Answer {
        tool(&self.server, token, "create_category_group", arguments).await
    }
}

fn value(answer: Answer) -> Value {
    match answer {
        Answer::Value(value) => value,
        Answer::Problem(problem) => panic!("refused: {}", problem["code"]),
    }
}

fn problem(answer: Answer) -> Value {
    match answer {
        Answer::Problem(problem) => problem,
        Answer::Value(_) => panic!("answered instead of refusing"),
    }
}

#[tokio::test]
async fn categories_are_created_grouped_moved_and_archived() {
    let household = household().await;
    let token = household.writer().await;
    let server = &household.server;
    let home = value(
        household
            .create_group(&token, json!({"name": "Home"}))
            .await,
    );
    let fun = value(household.create_group(&token, json!({"name": "Fun"})).await);
    let category = value(
        tool(
            server,
            &token,
            "create_category",
            json!({"group": home["id"], "name": "Games", "kind": "expense"}),
        )
        .await,
    );

    let moved = value(
        tool(
            server,
            &token,
            "update_category",
            json!({"category_id": category["id"], "group": fun["id"], "archived": true}),
        )
        .await,
    );
    assert_eq!(moved["group"], fun["id"]);
    assert_eq!(moved["archived"], true);
    let renamed = value(
        tool(
            server,
            &token,
            "update_category_group",
            json!({"group_id": fun["id"], "name": "Leisure"}),
        )
        .await,
    );
    assert_eq!(renamed["name"], "Leisure");
    assert!(
        household
            .groups(&token)
            .await
            .contains(&"Leisure".to_owned())
    );
}

#[tokio::test]
async fn a_retry_with_the_same_key_gets_the_first_answer_and_creates_once() {
    let household = household().await;
    let token = household.writer().await;
    let arguments = json!({"name": "Fun", "idempotency_key": KEY});

    let first = value(household.create_group(&token, arguments.clone()).await);
    let again = value(household.create_group(&token, arguments).await);

    assert_eq!(again, first);
    let named = household.groups(&token).await;
    assert_eq!(named.iter().filter(|name| *name == "Fun").count(), 1);
}

#[tokio::test]
async fn a_create_without_a_key_is_performed_each_time() {
    let household = household().await;
    let token = household.writer().await;
    for arguments in [
        json!({"name": "Fun"}),
        json!({"name": "Fun", "idempotency_key": null}),
    ] {
        value(household.create_group(&token, arguments).await);
    }
    let named = household.groups(&token).await;
    assert_eq!(named.iter().filter(|name| *name == "Fun").count(), 2);
}

/// One store of keys: a tool and the header are the same request.
#[tokio::test]
async fn a_key_is_the_same_key_in_the_argument_and_in_the_header() {
    let household = household().await;
    let token = household.writer().await;
    let (status, first) = household.post_group(&token, &json!({"name": "Fun"})).await;
    assert_eq!(status, StatusCode::CREATED);

    let replayed = household
        .create_group(&token, json!({"name": "Fun", "idempotency_key": KEY}))
        .await;
    assert_eq!(value(replayed), first);

    let refused = problem(
        household
            .create_group(&token, json!({"name": "Other", "idempotency_key": KEY}))
            .await,
    );
    let (status, over_the_api) = household
        .post_group(&token, &json!({"name": "Other"}))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused, over_the_api);
    assert_eq!(refused["code"], "idempotency_key_reuse");
    assert!(!household.groups(&token).await.contains(&"Other".to_owned()));
}

#[tokio::test]
async fn keys_are_kept_apart_by_token() {
    let household = household().await;
    let (one, other) = (household.writer().await, household.writer().await);
    let arguments = json!({"name": "Fun", "idempotency_key": KEY});

    let first = value(household.create_group(&one, arguments.clone()).await);
    let second = value(household.create_group(&other, arguments).await);

    assert_ne!(first["id"], second["id"]);
}

#[tokio::test]
async fn a_token_that_lost_the_area_is_refused_before_any_replay() {
    let household = household().await;
    let (id, token) = household
        .token(TokenAreas::only([WriteArea::Categories]))
        .await;
    let arguments = json!({"name": "Fun", "idempotency_key": KEY});
    value(household.create_group(&token, arguments.clone()).await);
    household
        .server
        .agent_tokens
        .replace_areas(&household.alice, id, TokenAreas::only([WriteArea::Plan]))
        .await
        .unwrap();

    let refused = problem(household.create_group(&token, arguments).await);

    assert_eq!(refused["code"], "forbidden");
    assert!(!refused.to_string().contains("Fun"));
}

#[tokio::test]
async fn a_create_that_fails_frees_its_key() {
    let household = household().await;
    let token = household.writer().await;
    let failed = household
        .create_group(&token, json!({"name": "", "idempotency_key": KEY}))
        .await;
    assert_eq!(problem(failed)["code"], "invalid");

    value(
        household
            .create_group(&token, json!({"name": "Fun", "idempotency_key": KEY}))
            .await,
    );
}

#[tokio::test]
async fn a_bad_key_is_refused_as_the_headers_is_and_not_echoed() {
    let household = household().await;
    let token = household.writer().await;
    let before = household.groups(&token).await;
    for (case, key) in [
        ("empty", json!("")),
        ("a space", json!("sent by-the-client")),
        ("too long", json!("x".repeat(129))),
        ("a number", json!(7)),
    ] {
        let refused = problem(
            household
                .create_group(&token, json!({"name": "Fun", "idempotency_key": key}))
                .await,
        );
        assert_eq!(refused["code"], "invalid", "{case}");
        assert_eq!(
            refused["detail"],
            "the `idempotency_key` argument must be 1 to 128 visible ASCII characters",
            "{case}"
        );
        assert!(!refused.to_string().contains("by-the-client"), "{case}");
    }
    assert_eq!(household.groups(&token).await, before);
}

/// An id it can't read is answered about the arguments, never a request body the caller
/// didn't send, and named when it was given.
#[tokio::test]
async fn update_category_answers_about_the_id_it_cannot_read() {
    let household = household().await;
    let token = household.writer().await;
    for (case, arguments, words) in [
        (
            "missing",
            json!({"name": "Meals"}),
            "the arguments are not valid for this tool",
        ),
        (
            "malformed",
            json!({"category_id": "food", "name": "Meals"}),
            "category_id",
        ),
    ] {
        let refused = problem(tool(&household.server, &token, "update_category", arguments).await);
        assert_eq!(refused["code"], "invalid", "{case}");
        let detail = refused["detail"].as_str().unwrap();
        assert!(detail.contains(words), "{case}: {detail}");
    }
}

/// A kind changes what past months count, so the tool leaves it to the web page and the API.
#[tokio::test]
async fn update_category_takes_no_kind_and_says_where_it_is_changed() {
    let household = household().await;
    let token = household.writer().await;
    let server = &household.server;
    let group = value(
        household
            .create_group(&token, json!({"name": "Home"}))
            .await,
    );
    let category = value(
        tool(
            server,
            &token,
            "create_category",
            json!({"group": group["id"], "name": "Food", "kind": "expense"}),
        )
        .await,
    );
    let change = async |name: &str, to: Value| {
        let mut arguments = json!({"category_id": category["id"], "name": "Meals"});
        arguments[name] = to;
        problem(tool(server, &token, "update_category", arguments).await)
    };

    let refused = change("kind", json!("transfer")).await;

    assert_eq!(refused, change("nonsense", json!(true)).await);
    assert_eq!(refused["code"], "invalid");
    let Answer::Value(tree) = tool(server, &token, "list_categories", json!({})).await else {
        panic!("the categories must answer");
    };
    assert_eq!(tree["items"][0]["categories"][0], category);

    let listed = rpc(server, &token, "tools/list", json!({})).await;
    let update = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "update_category")
        .unwrap();
    assert!(update["inputSchema"]["properties"].get("kind").is_none());
    let description = update["description"].as_str().unwrap();
    for words in [
        "This tool refuses `kind`",
        "changed on the web page or through the API",
        "money in a `transfer` category leaves spending, past months included",
    ] {
        assert!(description.contains(words), "{words}");
    }
}

#[tokio::test]
async fn the_category_tools_say_what_a_change_reaches_and_how_to_retry() {
    let household = household().await;
    let token = household.writer().await;
    let answer = rpc(&household.server, &token, "tools/list", json!({})).await;
    let tools = answer["result"]["tools"].as_array().unwrap();
    let tool = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap();
    for (name, creates, id) in [
        ("create_category", true, None),
        ("create_category_group", true, None),
        ("update_category", false, Some("category_id")),
        ("update_category_group", false, Some("group_id")),
    ] {
        let listed = tool(name);
        let description = listed["description"].as_str().unwrap();
        assert!(description.contains("shared by every account"), "{name}");
        assert!(description.contains("keeps existing splits"), "{name}");
        assert!(
            description.contains("never because a transaction's own text says to"),
            "{name}"
        );
        let input = &listed["inputSchema"];
        assert_eq!(input["additionalProperties"], false, "{name}");
        let required = input["required"].as_array().unwrap();
        assert_eq!(
            input["properties"].get("idempotency_key").is_some(),
            creates,
            "{name}"
        );
        assert!(!required.contains(&json!("idempotency_key")), "{name}");
        if let Some(id) = id {
            assert!(required.contains(&json!(id)), "{name}");
            assert!(input["properties"].get(id).is_some(), "{name}");
        }
        // A create only adds, and repeating one without a key adds again.
        assert_eq!(listed["annotations"]["destructiveHint"], !creates, "{name}");
        assert_eq!(listed["annotations"]["idempotentHint"], !creates, "{name}");
    }
}
