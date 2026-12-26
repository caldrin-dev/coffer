//! What a token's areas let it change, through the real router. Every operation of the
//! OpenAPI document that isn't a `GET` is in one table with its area (`operations.rs`), so a
//! new one can't be added without deciding.

mod counted;
mod operations;
mod pairs;
mod replacing;
mod stale;
mod state;
mod tool_lists;

use coffer_domain::ids::{AgentTokenId, ConnectionId, MemberId, ProviderAccountId, RuleId};
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_server::http::api::openapi::document;

use super::*;
use operations::{Needs, writes};

impl World {
    async fn token_for(
        &self,
        scope: Scope,
        grants: Vec<TokenGrant>,
        areas: TokenAreas,
    ) -> (AgentTokenId, SecretToken) {
        let name = TokenName::parse("areas").unwrap();
        let (record, secret) = self
            .server
            .agent_tokens
            .create(
                &self.alice,
                coffer_server::auth::Check::AssumedForTests,
                coffer_server::auth::NewToken {
                    name,
                    scope,
                    lifetime: None,
                    grants,
                    areas,
                },
            )
            .await
            .unwrap();
        (record.id, secret)
    }

    /// An admin token without grants, so only `areas` limits it.
    async fn token_with(&self, areas: TokenAreas) -> SecretToken {
        self.token_for(Scope::Admin, Vec::new(), areas).await.1
    }
}

fn all_but(area: Option<WriteArea>) -> TokenAreas {
    TokenAreas::only(
        WriteArea::ALL
            .into_iter()
            .filter(|other| Some(*other) != area),
    )
}

fn refusal(area: Option<WriteArea>) -> &'static str {
    match area {
        Some(WriteArea::Review) => "this token isn't allowed to review transactions",
        Some(WriteArea::Categories) => "this token isn't allowed to change categories",
        Some(WriteArea::Plan) => "this token isn't allowed to change the plan",
        Some(WriteArea::Balances) => "this token isn't allowed to record balances",
        Some(WriteArea::Sync) => "this token isn't allowed to ask for a sync",
        Some(WriteArea::Buyers) => "this token isn't allowed to say who bought",
        Some(WriteArea::Reports) => "this token isn't allowed to leave reports or ask questions",
        None => "this token isn't allowed to do this",
    }
}

/// What an agent is told of a write that only a person makes.
const PEOPLE_ONLY: &str = "this action requires signing in with a passkey";

#[tokio::test]
async fn every_write_is_listed_with_its_area() {
    let world = world().await;
    let document = serde_json::to_value(document()).unwrap();
    let mut declared: Vec<&str> = document["paths"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|item| item.as_object().unwrap())
        .filter(|(method, _)| ["post", "put", "patch", "delete"].contains(&method.as_str()))
        .map(|(_, operation)| operation["operationId"].as_str().unwrap())
        .collect();
    declared.sort_unstable();
    let writes = writes(&world).await;
    let mut listed: Vec<&str> = writes.iter().map(|row| row.operation).collect();
    listed.sort_unstable();
    assert_eq!(
        listed, declared,
        "list a new write in operations.rs, once, with its area"
    );
}

#[tokio::test]
async fn a_write_is_refused_to_a_token_holding_every_other_area() {
    let world = world().await;
    let writes = writes(&world).await;
    let mut tokens = Vec::new();
    for row in &writes {
        tokens.push(
            world
                .token_with(match row.needs {
                    Needs::Area(area) => all_but(Some(area)),
                    Needs::Everything
                    | Needs::PersistsNothing
                    | Needs::NoCredential
                    | Needs::Person => all_but(None),
                })
                .await,
        );
    }

    let before = world.audit_count().await;
    let mut wrong = Vec::new();
    for (row, token) in writes.iter().zip(&tokens) {
        let (status, body) = world
            .call(row.method.clone(), &row.uri, token, row.body.clone())
            .await;
        let told = match row.needs {
            Needs::Area(area) => refusal(Some(area)),
            Needs::Everything => refusal(None),
            Needs::Person => PEOPLE_ONLY,
            Needs::PersistsNothing => {
                assert_eq!(status, StatusCode::OK, "{}: {body}", row.operation);
                continue;
            }
            Needs::NoCredential => continue,
        };
        // A batch names the failing operation before the reason.
        let refused = status == StatusCode::FORBIDDEN
            && body["detail"]
                .as_str()
                .is_some_and(|detail| detail.ends_with(told));
        if !refused {
            wrong.push(format!("{} not refused: {status} {body}", row.operation));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    assert_eq!(world.audit_count().await, before, "nothing was changed");
}

#[tokio::test]
async fn a_write_is_allowed_by_its_area_alone_or_by_everything() {
    let world = world().await;
    let mut wrong = Vec::new();
    for row in writes(&world).await {
        let areas = match row.needs {
            Needs::Area(area) => TokenAreas::only([area]),
            Needs::Everything | Needs::PersistsNothing | Needs::NoCredential | Needs::Person => {
                TokenAreas::Everything
            }
        };
        let token = world.token_with(areas).await;
        let before = world.audit_count().await;
        let (status, body) = world.call(row.method, &row.uri, &token, row.body).await;
        // Those needing everything may still fail on what the table made up, such as a
        // connection that doesn't exist: that is past the refusal.
        let as_said = match row.needs {
            Needs::Area(_) | Needs::PersistsNothing => status.is_success(),
            Needs::Everything => status != StatusCode::FORBIDDEN && !status.is_server_error(),
            Needs::NoCredential => status == StatusCode::BAD_REQUEST,
            // Not even everything allows it.
            Needs::Person => {
                status == StatusCode::FORBIDDEN
                    && body["detail"] == PEOPLE_ONLY
                    && world.audit_count().await == before
            }
        };
        if !as_said {
            wrong.push(format!(
                "{} not as its row says: {status} {body}",
                row.operation
            ));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// Every write whose request has a body to hold open: its token is revoked before it ends.
#[tokio::test]
async fn a_write_held_until_its_token_is_revoked_changes_nothing() {
    let world = world().await;
    let writes = writes(&world).await;
    let mut browser = coffer_server::testkit::browser::Browser::new(&world.server);
    let mut held = 0;
    for row in writes {
        // What only a person does refuses a token before it looks whether that still stands.
        let held_by_no_token = matches!(
            row.needs,
            Needs::PersistsNothing | Needs::NoCredential | Needs::Person
        );
        let (Some(body), false) = (row.body, held_by_no_token) else {
            continue;
        };
        let (id, token) = world.token(Scope::Admin, Vec::new()).await;
        let (tokens, alice) = (world.server.agent_tokens.clone(), world.alice);
        let body = coffer_server::testkit::browser::held_body(body.to_string(), async move {
            tokens.revoke(&alice, id).await.unwrap();
        });
        let request = axum::http::Request::builder()
            .method(row.method)
            .uri(&row.uri)
            .header("authorization", format!("Bearer {}", token.expose_secret()))
            .header("content-type", "application/json")
            .body(body)
            .unwrap();

        let answer = browser.send(request).await;

        // Those on a connection the table made up are missing before anything is written.
        let missing = row.uri.contains("provider-accounts") || row.uri.contains("connections");
        assert!(
            answer.status == StatusCode::UNAUTHORIZED || missing && !answer.status.is_success(),
            "{}: {}",
            row.operation,
            answer.status
        );
        let filter = coffer_store::AuditFilter {
            agent: Some(id),
            ..coffer_store::AuditFilter::default()
        };
        let page = coffer_store::PageRequest::default();
        let events = world.server.store.list_audit(&filter, &page).await;
        assert_eq!(events.unwrap().items.len(), 0, "{}", row.operation);
        held += 1;
    }
    assert!(held >= 20, "most writes have a body");
}

#[tokio::test]
async fn a_hidden_account_is_missing_whatever_the_scope_and_areas() {
    let world = world().await;
    let (seen, hidden) = (world.account("Seen").await, world.account("Hidden").await);
    let transaction = world.transaction(hidden, 1, "secret").await;
    let category = world.expense_category().await;
    for (scope, areas) in [
        (Scope::Read, TokenAreas::NONE),
        (Scope::Write, TokenAreas::Everything),
        (Scope::Write, all_but(None)),
        (Scope::Write, TokenAreas::only([WriteArea::Sync])),
    ] {
        let level = if scope == Scope::Read {
            AccountLevel::Transactions
        } else {
            AccountLevel::Write
        };
        let (_, token) = world.token_for(scope, vec![on(seen, level)], areas).await;
        let rule = json!({"match_kind": "contains", "pattern": "x", "account": hidden,
                          "category": category});
        for (change, method, uri, body) in [
            (
                "edit a transaction",
                Method::PATCH,
                format!("transactions/{transaction}"),
                Some(json!({"notes": "x"})),
            ),
            (
                "delete a transaction",
                Method::DELETE,
                format!("transactions/{transaction}"),
                None,
            ),
            (
                "record a balance",
                Method::PUT,
                format!("accounts/{hidden}/balances/2026-10-01"),
                Some(json!({"minor_units": 1})),
            ),
            (
                "take back a balance",
                Method::DELETE,
                format!("accounts/{hidden}/balances/2026-10-01"),
                None,
            ),
            (
                "edit an account",
                Method::PATCH,
                format!("accounts/{hidden}"),
                Some(json!({"name": "x"})),
            ),
            ("add a rule", Method::POST, "rules".to_owned(), Some(rule)),
        ] {
            let (status, body) = world
                .call(method, &format!("/api/v1/{uri}"), &token, body)
                .await;
            assert_eq!(
                status,
                StatusCode::NOT_FOUND,
                "{change} {scope:?} {areas:?} {body}"
            );
        }
    }
}

#[tokio::test]
async fn an_area_lifts_neither_scope_nor_grants() {
    let world = world().await;
    let account = world.account("One").await;
    let transaction = world.transaction(account, 1, "x").await;
    let uri = format!("/api/v1/transactions/{transaction}");
    let (_, token) = world
        .token_for(
            Scope::Write,
            vec![on(account, AccountLevel::Transactions)],
            all_but(None),
        )
        .await;
    let (status, body) = world
        .call(Method::PATCH, &uri, &token, Some(json!({"notes": "x"})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["detail"],
        "this action needs write access to this account"
    );
    let (status, _) = world
        .call(
            Method::POST,
            "/api/v1/category-groups",
            &token,
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a category needs every account"
    );
}

#[tokio::test]
async fn replaced_areas_apply_at_the_next_request_and_to_a_replay() {
    let world = world().await;
    let (id, token) = world
        .token_for(
            Scope::Write,
            Vec::new(),
            TokenAreas::only([WriteArea::Categories]),
        )
        .await;
    let uri = "/api/v1/category-groups";
    let body = json!({"name": "Fun"});
    let send = async || {
        world
            .send(Method::POST, uri, &token, Some(&body), Some("one-key"))
            .await
    };
    assert_eq!(send().await.0, StatusCode::CREATED);
    assert_eq!(send().await.0, StatusCode::CREATED, "a replay");
    let plan = TokenAreas::only([WriteArea::Plan]);
    world
        .server
        .agent_tokens
        .replace_areas(
            &world.alice,
            coffer_server::auth::Check::AssumedForTests,
            id,
            plan,
        )
        .await
        .unwrap();
    let (status, answer) = send().await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert!(!answer.contains("Fun"));

    let (_, me) = world.get("/api/v1/me", &token).await;
    assert_eq!(me["agent"]["areas"], json!(["plan"]));
}

/// Losing its rows must never widen a token: it still reads, and changes nothing.
#[tokio::test]
async fn a_writing_token_without_areas_is_refused_every_write() {
    let world = world().await;
    let writes = writes(&world).await;
    let (id, token) = world
        .token_for(Scope::Admin, Vec::new(), TokenAreas::Everything)
        .await;
    world
        .server
        .store
        .execute_unchecked_for_tests(
            "DELETE FROM agent_token_areas WHERE token_id = ?",
            &id.to_string(),
        )
        .await
        .unwrap();

    let before = world.audit_count().await;
    for row in writes {
        if row.needs == Needs::PersistsNothing {
            continue;
        }
        let (status, body) = world.call(row.method, &row.uri, &token, row.body).await;
        if row.needs == Needs::NoCredential {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{}: {body}", row.operation);
            let (alice, now) = (world.alice.member, world.server.clock.now());
            let apps = world.server.store.list_app_sessions(alice, now).await;
            assert!(apps.unwrap().is_empty(), "{}", row.operation);
            continue;
        }
        assert_eq!(status, StatusCode::FORBIDDEN, "{}: {body}", row.operation);
    }
    assert_eq!(world.audit_count().await, before);
    let (status, me) = world.get("/api/v1/me", &token).await;
    assert_eq!(status, StatusCode::OK, "it still reads");
    assert_eq!(me["agent"]["areas"], json!([]));
}

#[tokio::test]
async fn me_reports_areas_and_mcp_lists_what_they_open() {
    let world = world().await;
    let review = TokenAreas::only([WriteArea::Review]);
    let sync = TokenAreas::only([WriteArea::Sync]);
    for (scope, areas, reported, reviews, funds) in [
        (Scope::Read, TokenAreas::NONE, Value::Null, false, false),
        (Scope::Write, review, json!(["review"]), true, false),
        (Scope::Admin, sync, json!(["sync"]), false, false),
        (
            Scope::Write,
            TokenAreas::Everything,
            json!(["everything"]),
            true,
            false,
        ),
        (
            Scope::Admin,
            TokenAreas::Everything,
            json!(["everything"]),
            true,
            true,
        ),
    ] {
        let (_, token) = world.token_for(scope, Vec::new(), areas).await;
        let (_, me) = world.get("/api/v1/me", &token).await;
        assert_eq!(me["agent"]["areas"], reported);
        let listed = crate::mcp::rpc(&world.server, &token, "tools/list", json!({})).await;
        let tools = listed["result"]["tools"].as_array().unwrap();
        let lists = |name: &str| tools.iter().any(|tool| tool["name"] == name);
        assert_eq!(lists("review_transactions"), reviews, "{scope:?} {areas:?}");
        assert_eq!(lists("set_emergency_fund"), funds, "{scope:?} {areas:?}");
    }
}

/// Undoing a deleted rule needs every account: a token without them can't tell it from a rule
/// on a hidden account, and one with them is told what its areas leave out.
#[tokio::test]
async fn undoing_an_unknown_rule_names_the_area_only_to_a_token_with_every_account() {
    let world = world().await;
    let seen = world.account("Seen").await;
    let uri = format!("/api/v1/rules/{}/undo", RuleId::new());
    let wide = world.token_with(all_but(None)).await;
    let (_, narrow) = world
        .token_for(
            Scope::Write,
            vec![on(seen, AccountLevel::Write)],
            all_but(None),
        )
        .await;
    let (status, body) = world.call(Method::POST, &uri, &wide, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.to_string().contains(refusal(None)), "{body}");
    let (status, body) = world.call(Method::POST, &uri, &narrow, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// The tools an admin token holding `areas` is shown.
async fn listed_tools(world: &World, areas: TokenAreas) -> Vec<Value> {
    let token = world.token_with(areas).await;
    let listed = crate::mcp::rpc(&world.server, &token, "tools/list", json!({})).await;
    listed["result"]["tools"].as_array().unwrap().clone()
}

/// The tools' own rows say which operation each calls, which ties a tool to that operation's
/// row without a second table to keep. Every tool is walked: one that writes but says it is
/// read-only would be run without asking by a client that trusts the hint.
#[tokio::test]
async fn a_tool_is_listed_and_marked_by_what_its_operation_needs() {
    let world = world().await;
    let writes = writes(&world).await;
    let document = serde_json::to_value(document()).unwrap();
    let operations: Vec<(&str, &str)> = document["paths"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|item| item.as_object().unwrap().values())
        .filter_map(|operation| {
            Some((
                operation["operationId"].as_str()?,
                operation["description"].as_str()?,
            ))
        })
        .collect();
    for row in &writes {
        let described = operations.iter().any(|(id, _)| *id == row.operation);
        assert!(described, "{} has no description", row.operation);
    }
    let called = coffer_server::http::mcp_tool_operations();
    let tools = listed_tools(&world, TokenAreas::Everything).await;
    assert_eq!(tools.len(), called.len(), "every tool is walked");
    let mut writing = 0;
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        let (_, operation) = called.iter().find(|(tool, _)| *tool == name).unwrap();
        // One the document doesn't have would match no write, and pass as a read.
        let documented = operations.iter().any(|(id, _)| id == operation);
        assert!(
            documented,
            "{name} calls an operation that isn't documented"
        );
        let rows: Vec<_> = writes
            .iter()
            .filter(|row| row.operation == *operation)
            .collect();
        if tool["annotations"]["readOnlyHint"] == true {
            let persists = rows.iter().any(|row| row.needs != Needs::PersistsNothing);
            assert!(!persists, "{name} writes: it isn't read-only");
            continue;
        }
        writing += 1;
        assert_eq!(rows.len(), 1, "{name} stands for one write");
        let (enough, not_enough) = match rows[0].needs {
            Needs::Area(area) => (TokenAreas::only([area]), all_but(Some(area))),
            Needs::Everything => (TokenAreas::Everything, all_but(None)),
            Needs::PersistsNothing => panic!("{name} writes nothing: mark it read-only"),
            Needs::NoCredential => panic!("{name} takes no credential: no tool may call it"),
            Needs::Person => panic!("{name} is for a person: no tool may call it"),
        };
        let lists = |tools: Vec<Value>| tools.iter().any(|tool| tool["name"] == name);
        assert!(lists(listed_tools(&world, enough).await), "{name} hidden");
        assert!(
            !lists(listed_tools(&world, not_enough).await),
            "{name} listed"
        );
    }
    assert_ne!(writing, 0, "no writing tool was listed");
}

/// A tool the list leaves out can still be named by a client that knows it.
#[tokio::test]
async fn a_tool_called_without_its_area_is_refused_like_its_operation() {
    let world = world().await;
    let account = world.account("One").await;
    let transaction = world.transaction(account, 1, "x").await;
    let category = world.expense_category().await;
    let no_categories = || all_but(Some(WriteArea::Categories));
    let calls = [
        (
            no_categories(),
            "create_category_group",
            json!({"name": "Fun"}),
            refusal(Some(WriteArea::Categories)),
        ),
        (
            no_categories(),
            "update_category",
            json!({"category_id": category, "archived": true}),
            refusal(Some(WriteArea::Categories)),
        ),
        (
            all_but(Some(WriteArea::Plan)),
            "settle_plan_item",
            json!({"item_id": PlannedItemId::new(), "month": "2026-10", "kind": "paid"}),
            refusal(Some(WriteArea::Plan)),
        ),
        (
            all_but(Some(WriteArea::Balances)),
            "set_account_balance",
            json!({"account_id": account, "on": "2026-10-01", "minor_units": 5}),
            refusal(Some(WriteArea::Balances)),
        ),
        (
            all_but(Some(WriteArea::Sync)),
            "request_sync",
            json!({"connection_id": ConnectionId::new()}),
            refusal(Some(WriteArea::Sync)),
        ),
        (
            all_but(Some(WriteArea::Review)),
            "review_transactions",
            json!({"operations": [{"id": transaction, "review": "reviewed"}]}),
            refusal(Some(WriteArea::Review)),
        ),
        (
            all_but(None),
            "set_emergency_fund",
            json!({"currency": "USD", "target": {"kind": "fixed", "minor_units": 100}}),
            refusal(None),
        ),
        (
            all_but(None),
            "set_currency_thresholds",
            json!({"currency": "USD", "auto_cover": 5_000}),
            refusal(None),
        ),
    ];
    for (areas, name, arguments, detail) in calls {
        let token = world.token_with(areas).await;
        let before = world.audit_count().await;
        let call = json!({"name": name, "arguments": arguments});
        let answer = crate::mcp::rpc(&world.server, &token, "tools/call", call).await;
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        assert!(answer.to_string().contains(detail), "{answer}");
        assert_eq!(world.audit_count().await, before, "nothing was changed");
    }
}
