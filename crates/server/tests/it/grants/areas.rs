//! What a token's areas let it change, through the real router. Every operation of the
//! OpenAPI document that isn't a `GET` is in one table with its area, so a new one can't be
//! added without deciding.

use std::collections::BTreeSet;

use coffer_domain::ids::{AgentTokenId, ConnectionId, MemberId, ProviderAccountId};
use coffer_domain::policy::{TokenAreas, WriteArea};
use coffer_server::http::api::openapi::document;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Needs {
    Area(WriteArea),
    Everything,
    /// It answers a question and stores nothing.
    PersistsNothing,
}

struct Write {
    operation: &'static str,
    needs: Needs,
    method: Method,
    uri: String,
    body: Option<Value>,
}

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
            .create(&self.alice, name, scope, None, grants, areas)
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
        None => "this token isn't allowed to do this",
    }
}

/// Every write of the API, on things that exist where the server looks them up before it
/// decides.
#[expect(clippy::too_many_lines, reason = "one table, one row per operation")]
async fn writes(world: &World) -> Vec<Write> {
    use Needs::{Area, Everything, PersistsNothing};
    use WriteArea::{Balances, Categories, Plan, Review, Sync};

    let full = world.token_with(TokenAreas::Everything).await;
    let (account, other) = (world.account("One").await, world.account("Two").await);
    let first = world.transaction(account, 1, "first").await;
    let second = world.transaction(account, 2, "second").await;
    let category = world.expense_category().await;
    let item = world.planned_item("Holiday", None, category, 100).await;
    let created = async |uri: &str, body: Value| {
        let (status, made) = world.call(Method::POST, uri, &full, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{uri}: {made}");
        made["id"].as_str().unwrap().to_owned()
    };
    let group = created("/api/v1/category-groups", json!({"name": "Fun"})).await;
    let entry = |account: AccountId, amount: i64| {
        json!({"account": account, "posted_on": "2026-10-03", "minor_units": amount,
               "description": "moved"})
    };
    let out = created("/api/v1/transactions", entry(account, -500)).await;
    let into = created("/api/v1/transactions", entry(other, 500)).await;
    let link = created(
        "/api/v1/transfer-links",
        json!({"outflow": out, "inflow": into}),
    )
    .await;
    let rule_body = json!({"match_kind": "contains", "pattern": "shop", "category": category});
    let rule = created("/api/v1/rules", rule_body.clone()).await;

    let (connection, provider_account) = (ConnectionId::new(), ProviderAccountId::new());
    let row = |operation, needs, method, uri: String, body| Write {
        operation,
        needs,
        method,
        uri: format!("/api/v1/{uri}"),
        body,
    };
    let (post, put) = (|| Method::POST, || Method::PUT);
    let (patch, delete) = (|| Method::PATCH, || Method::DELETE);
    let new_account = json!({"name": "New", "kind": "savings", "currency": "EUR"});
    let new_item = json!({"name": "Rent", "category": category, "direction": "outflow",
        "amount": {"minor_units": 100, "currency": "USD"},
        "schedule": {"type": "one_off", "on": "2027-03-01"}});
    let setup = json!({"label": "Bank", "setup_token": "made-up"});
    let batch = json!({"operations": [{"id": first, "patch": {"review": "reviewed"}}]});
    vec![
        row(
            "updateTransaction",
            Area(Review),
            patch(),
            format!("transactions/{first}"),
            Some(json!({"notes": "seen"})),
        ),
        row(
            "batchUpdateTransactions",
            Area(Review),
            post(),
            "transactions/batch".into(),
            Some(batch),
        ),
        row(
            "createCategoryGroup",
            Area(Categories),
            post(),
            "category-groups".into(),
            Some(json!({"name": "More"})),
        ),
        row(
            "updateCategoryGroup",
            Area(Categories),
            patch(),
            format!("category-groups/{group}"),
            Some(json!({"name": "Less"})),
        ),
        row(
            "createCategory",
            Area(Categories),
            post(),
            "categories".into(),
            Some(json!({"group": group, "name": "Games", "kind": "expense"})),
        ),
        row(
            "updateCategory",
            Area(Categories),
            patch(),
            format!("categories/{category}"),
            Some(json!({"name": "Renamed"})),
        ),
        row(
            "createPlanItem",
            Area(Plan),
            post(),
            "plan-items".into(),
            Some(new_item),
        ),
        row(
            "updatePlanItem",
            Area(Plan),
            patch(),
            format!("plan-items/{item}"),
            Some(json!({"name": "Trip"})),
        ),
        row(
            "settlePlanItem",
            Area(Plan),
            put(),
            format!("plan-items/{item}/settlements/2026-10"),
            Some(json!({"kind": "paid"})),
        ),
        row(
            "unsettlePlanItem",
            Area(Plan),
            delete(),
            format!("plan-items/{item}/settlements/2026-10"),
            None,
        ),
        row(
            "setBalance",
            Area(Balances),
            put(),
            format!("accounts/{account}/balances/2026-10-01"),
            Some(json!({"minor_units": 5})),
        ),
        row(
            "syncConnection",
            Area(Sync),
            post(),
            format!("connections/{connection}/sync"),
            None,
        ),
        row(
            "whatIfForecast",
            PersistsNothing,
            post(),
            "forecast/what-if".into(),
            Some(json!({})),
        ),
        row(
            "createAccount",
            Everything,
            post(),
            "accounts".into(),
            Some(new_account),
        ),
        row(
            "updateAccount",
            Everything,
            patch(),
            format!("accounts/{account}"),
            Some(json!({"name": "Renamed"})),
        ),
        row(
            "createSimpleFinConnection",
            Everything,
            post(),
            "connections/simplefin".into(),
            Some(setup),
        ),
        row(
            "reconnectSimpleFin",
            Everything,
            post(),
            format!("connections/{connection}/simplefin/reconnect"),
            Some(json!({"setup_token": "made-up"})),
        ),
        row(
            "removeConnection",
            Everything,
            delete(),
            format!("connections/{connection}"),
            None,
        ),
        row(
            "setManualRate",
            Everything,
            put(),
            "fx/manual-rates/USD/2026-10-01".into(),
            Some(json!({"rate": "1.1"})),
        ),
        row(
            "removeManualRate",
            Everything,
            delete(),
            "fx/manual-rates/USD/2026-10-01".into(),
            None,
        ),
        row(
            "setEmergencyFund",
            Everything,
            put(),
            "household/emergency-funds/USD".into(),
            Some(json!({"minor_units": 100})),
        ),
        row(
            "removeEmergencyFund",
            Everything,
            delete(),
            "household/emergency-funds/USD".into(),
            None,
        ),
        row(
            "updateHouseholdSettings",
            Everything,
            patch(),
            "household/settings".into(),
            Some(json!({"default_horizon_months": 6})),
        ),
        row(
            "bindProviderAccount",
            Everything,
            post(),
            format!("provider-accounts/{provider_account}/bind"),
            Some(json!({"account": account})),
        ),
        row(
            "createAccountForProviderAccount",
            Everything,
            post(),
            format!("provider-accounts/{provider_account}/create-account"),
            Some(json!({})),
        ),
        row(
            "dismissProviderAccount",
            Everything,
            post(),
            format!("provider-accounts/{provider_account}/dismiss"),
            None,
        ),
        row(
            "restoreProviderAccount",
            Everything,
            post(),
            format!("provider-accounts/{provider_account}/restore"),
            None,
        ),
        row(
            "createRule",
            Everything,
            post(),
            "rules".into(),
            Some(rule_body),
        ),
        row(
            "updateRule",
            Everything,
            patch(),
            format!("rules/{rule}"),
            Some(json!({"pattern": "store"})),
        ),
        row(
            "applyRule",
            Everything,
            post(),
            format!("rules/{rule}/apply"),
            None,
        ),
        row(
            "undoRule",
            Everything,
            post(),
            format!("rules/{rule}/undo"),
            None,
        ),
        row(
            "deleteRule",
            Everything,
            delete(),
            format!("rules/{rule}"),
            None,
        ),
        row(
            "createTransaction",
            Everything,
            post(),
            "transactions".into(),
            Some(entry(account, -7)),
        ),
        row(
            "dismissDuplicate",
            Everything,
            post(),
            format!("transactions/{first}/dismiss-duplicate"),
            None,
        ),
        row(
            "mergeTransactions",
            Everything,
            post(),
            format!("transactions/{first}/merge"),
            Some(json!({"duplicate": second})),
        ),
        row(
            "unmergeTransaction",
            Everything,
            post(),
            format!("transactions/{first}/unmerge"),
            Some(json!({"source": MemberId::new()})),
        ),
        row(
            "createTransferLink",
            Everything,
            post(),
            "transfer-links".into(),
            Some(json!({"outflow": first, "inflow": into})),
        ),
        row(
            "removeTransferLink",
            Everything,
            delete(),
            format!("transfer-links/{link}"),
            None,
        ),
        row(
            "deletePlanItem",
            Everything,
            delete(),
            format!("plan-items/{item}"),
            None,
        ),
        row(
            "deleteTransaction",
            Everything,
            delete(),
            format!("transactions/{second}"),
            None,
        ),
    ]
}

#[tokio::test]
async fn every_write_needs_the_area_it_is_listed_with() {
    let world = world().await;
    let writes = writes(&world).await;

    let document = serde_json::to_value(document()).unwrap();
    let declared: BTreeSet<String> = document["paths"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|item| item.as_object().unwrap())
        .filter(|(method, _)| ["post", "put", "patch", "delete"].contains(&method.as_str()))
        .map(|(_, operation)| operation["operationId"].as_str().unwrap().to_owned())
        .collect();
    let listed: BTreeSet<String> = writes.iter().map(|row| row.operation.to_owned()).collect();
    assert_eq!(listed, declared, "list a new write here with its area");

    let before = world.audit_count().await;
    let mut wrong = Vec::new();
    for row in &writes {
        let area = match row.needs {
            Needs::Area(area) => Some(area),
            Needs::Everything => None,
            Needs::PersistsNothing => {
                let token = world.token_with(all_but(None)).await;
                let (status, _) = world
                    .call(row.method.clone(), &row.uri, &token, row.body.clone())
                    .await;
                assert_eq!(status, StatusCode::OK, "{}", row.operation);
                continue;
            }
        };
        let token = world.token_with(all_but(area)).await;
        let (status, body) = world
            .call(row.method.clone(), &row.uri, &token, row.body.clone())
            .await;
        if status != StatusCode::FORBIDDEN
            || !body["detail"]
                .as_str()
                .is_some_and(|detail| detail.ends_with(refusal(area)))
        {
            wrong.push(format!("{} not refused: {status} {body}", row.operation));
        }
    }
    let tokens_made = writes.len();
    assert_eq!(wrong, Vec::<String>::new());
    assert_eq!(
        world.audit_count().await,
        before + tokens_made,
        "only the tokens' own creations are audited"
    );

    for row in &writes {
        let areas = match row.needs {
            Needs::Area(area) => TokenAreas::only([area]),
            Needs::Everything | Needs::PersistsNothing => TokenAreas::Everything,
        };
        let token = world.token_with(areas).await;
        let (status, body) = world
            .call(row.method.clone(), &row.uri, &token, row.body.clone())
            .await;
        if status == StatusCode::FORBIDDEN || status.is_server_error() {
            wrong.push(format!("{} not allowed: {status} {body}", row.operation));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

#[tokio::test]
async fn a_hidden_account_is_missing_whatever_the_areas() {
    let world = world().await;
    let (seen, hidden) = (world.account("Seen").await, world.account("Hidden").await);
    let transaction = world.transaction(hidden, 1, "secret").await;
    for areas in [
        TokenAreas::Everything,
        all_but(None),
        TokenAreas::only([WriteArea::Sync]),
    ] {
        let (_, token) = world
            .token_for(Scope::Write, vec![on(seen, AccountLevel::Write)], areas)
            .await;
        let rule = json!({"match_kind": "contains", "pattern": "x", "account": hidden});
        for (method, uri, body) in [
            (
                Method::PATCH,
                format!("transactions/{transaction}"),
                Some(json!({"notes": "x"})),
            ),
            (Method::DELETE, format!("transactions/{transaction}"), None),
            (
                Method::PUT,
                format!("accounts/{hidden}/balances/2026-10-01"),
                Some(json!({"minor_units": 1})),
            ),
            (
                Method::PATCH,
                format!("accounts/{hidden}"),
                Some(json!({"name": "x"})),
            ),
            (Method::POST, "rules".to_owned(), Some(rule)),
        ] {
            let (status, _) = world
                .call(method, &format!("/api/v1/{uri}"), &token, body)
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri} {areas:?}");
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
        .replace_areas(&world.alice, id, plan)
        .await
        .unwrap();
    let (status, answer) = send().await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert!(!answer.contains("Fun"));

    let (_, me) = world.get("/api/v1/me", &token).await;
    assert_eq!(me["agent"]["areas"], json!(["plan"]));

    let empty = world
        .server
        .agent_tokens
        .replace_areas(&world.alice, id, TokenAreas::NONE)
        .await;
    assert!(empty.is_err(), "areas can't be emptied");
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
