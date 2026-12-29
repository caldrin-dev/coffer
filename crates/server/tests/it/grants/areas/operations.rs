//! Every operation of the API that isn't a `GET`, with the area it needs: the table the tests
//! walk. A new write is listed here, or a test fails.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Needs {
    Area(WriteArea),
    Everything,
    /// It answers a question and stores nothing.
    PersistsNothing,
    /// It takes no credential, so a token changes nothing about it.
    NoCredential,
    /// A person does it, signed in or from the app: a token never, whatever it holds.
    Person,
}

pub(super) struct Write {
    pub(super) operation: &'static str,
    pub(super) needs: Needs,
    pub(super) method: Method,
    pub(super) uri: String,
    pub(super) body: Option<Value>,
}

/// One row. `call` is the method and the path under `/api/v1/`.
fn row(operation: &'static str, needs: Needs, call: &str, body: impl Into<Option<Value>>) -> Write {
    let (method, path) = call.split_once(' ').unwrap();
    Write {
        operation,
        needs,
        method: method.parse().unwrap(),
        uri: format!("/api/v1/{path}"),
        body: body.into(),
    }
}

/// Every write, on things that exist where the server looks them up before it decides.
/// Those needing an area come in an order that lets each of them succeed.
pub(super) async fn writes(world: &World) -> Vec<Write> {
    let full = world.token_with(TokenAreas::Everything).await;
    let (account, other) = (world.account("One").await, world.account("Two").await);
    let category = world.expense_category().await;
    let mut rows = area_writes(world, &full, account, category).await;
    rows.extend(transaction_writes(world, &full, account, other).await);
    rows.extend(rule_writes(world, &full, category).await);
    rows.extend(connection_writes(account));
    rows.extend(household_writes(world, account, category).await);
    rows.push(row(
        "createAppSession",
        Needs::NoCredential,
        "POST app-sessions",
        json!({"code": "x", "verifier": "x"}),
    ));
    let question = json!({"question": "One purchase?", "answers": ["Yes", "No"],
                          "if_unanswered": "Nothing", "last_day": "2027-01-20"});
    let question = created(world, &full, "agent-questions", question).await;
    // Before the app's session ends, since a walk may answer from it.
    rows.push(row(
        "answerAgentQuestion",
        Needs::Person,
        &format!("PUT agent-questions/{question}/answer"),
        json!({"place": 0}),
    ));
    let import = coffer_domain::ids::StatementImportId::new();
    let into = json!({"new_account": {"name": "Card"}});
    rows.extend([
        // It stores nothing, but only a person shares a file.
        row(
            "previewStatementImport",
            Needs::Person,
            "POST statement-imports/preview",
            json!({"content": "x"}),
        ),
        row(
            "importStatement",
            Needs::Person,
            "POST statement-imports",
            json!({"operation": import, "plan": "x", "content": "x", "into": into}),
        ),
        row(
            "undoStatementImport",
            Needs::Person,
            &format!("POST statement-imports/{import}/undo"),
            json!({"plan": "x"}),
        ),
    ]);
    rows.push(row(
        "endAppSession",
        Needs::Everything,
        "DELETE app-sessions/current",
        None,
    ));
    rows.push(row(
        "whatIfForecast",
        Needs::PersistsNothing,
        "POST forecast/what-if",
        json!({}),
    ));
    rows
}

/// Creates something as `token` and answers its id.
async fn created(world: &World, token: &SecretToken, path: &str, body: Value) -> String {
    let uri = format!("/api/v1/{path}");
    let (status, made) = world.call(Method::POST, &uri, token, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{uri}: {made}");
    made["id"].as_str().unwrap().to_owned()
}

async fn area_writes(
    world: &World,
    full: &SecretToken,
    account: AccountId,
    category: CategoryId,
) -> Vec<Write> {
    use Needs::Area;
    use WriteArea::{Balances, Categories, Review, Sync};

    let transaction = world.transaction(account, 1, "reviewed").await;
    let batch = json!({"operations": [{"id": transaction, "patch": {"review": "reviewed"}}]});
    let group = created(world, full, "category-groups", json!({"name": "Fun"})).await;
    let connection = world.connection(&[("Bank", None)]).await;
    let mut rows = vec![
        row(
            "updateTransaction",
            Area(Review),
            &format!("PATCH transactions/{transaction}"),
            json!({"notes": "seen"}),
        ),
        row(
            "batchUpdateTransactions",
            Area(Review),
            "POST transactions/batch",
            batch,
        ),
        row(
            "createCategoryGroup",
            Area(Categories),
            "POST category-groups",
            json!({"name": "More"}),
        ),
        row(
            "updateCategoryGroup",
            Area(Categories),
            &format!("PATCH category-groups/{group}"),
            json!({"name": "Less"}),
        ),
        row(
            "createCategory",
            Area(Categories),
            "POST categories",
            json!({"group": group, "name": "Games", "kind": "expense"}),
        ),
        row(
            "updateCategory",
            Area(Categories),
            &format!("PATCH categories/{category}"),
            json!({"name": "Renamed"}),
        ),
        row(
            "setBalance",
            Area(Balances),
            &format!("PUT accounts/{account}/balances/2026-10-01"),
            json!({"minor_units": 5}),
        ),
        row(
            "removeBalance",
            Area(Balances),
            &format!("DELETE accounts/{account}/balances/2026-10-01"),
            None,
        ),
        row(
            "syncConnection",
            Area(Sync),
            &format!("POST connections/{connection}/sync"),
            None,
        ),
        row(
            "createAgentReport",
            Area(WriteArea::Reports),
            "POST agent-reports",
            json!({"from": "2026-10-01", "to": "2026-10-07", "text": "A quiet week."}),
        ),
        row(
            "createAgentQuestion",
            Area(WriteArea::Reports),
            "POST agent-questions",
            json!({"question": "One purchase?", "answers": ["Yes", "No"],
                   "if_unanswered": "Nothing", "last_day": "2027-01-20"}),
        ),
    ];
    rows.extend(buyer_writes(world, full, account, connection).await);
    rows.extend(plan_writes(world, full, category).await);
    rows
}

async fn buyer_writes(
    world: &World,
    full: &SecretToken,
    account: AccountId,
    connection: ConnectionId,
) -> Vec<Write> {
    let buyers = Needs::Area(WriteArea::Buyers);
    let name = Some("CLEO");
    world.imported_by(connection, account, "Cards", name).await;
    let (_, listed) = world.get("/api/v1/buyers", full).await;
    // The account's own place: an answer for the household takes every account.
    let mut places = listed["items"].as_array().unwrap().iter();
    let place = places.find(|place| place["account"] == json!(account));
    let candidate = &place.unwrap()["id"];
    let is_none = json!({"candidate": candidate, "is": "not_a_member", "was": null});
    let holders = json!({"members": [world.alice.member], "was": []});
    vec![
        row("setBuyer", buyers, "PUT buyers", is_none),
        row(
            "setAccountHolders",
            buyers,
            &format!("PUT accounts/{account}/holders"),
            holders,
        ),
    ]
}

/// A budget of 1.00 a month with 3.00 spent on it `today`, beside an emergency fund; its id.
async fn overspent_budget(world: &World, full: &SecretToken, today: &str) -> String {
    let group = created(world, full, "category-groups", json!({"name": "Out"})).await;
    let cafes = json!({"group": group, "name": "Cafes", "kind": "expense"});
    let cafes = created(world, full, "categories", cafes).await;
    let cash = json!({"name": "Cash", "kind": "checking", "currency": "USD"});
    let cash = created(world, full, "accounts", cash).await;
    let spent = json!({"account": cash, "posted_on": today, "minor_units": -300,
                       "description": "Coffee"});
    let spent = created(world, full, "transactions", spent).await;
    for (method, uri, body) in [
        (
            Method::PATCH,
            format!("/api/v1/transactions/{spent}"),
            json!({"splits": [{"category": cafes, "minor_units": -300}]}),
        ),
        (
            Method::PUT,
            format!("/api/v1/accounts/{cash}/balances/{today}"),
            json!({"minor_units": 1_000}),
        ),
    ] {
        let (status, _) = world.call(method, &uri, full, Some(body)).await;
        assert!(status.is_success(), "{uri}");
    }
    let dollars = serde_json::from_value(json!("USD")).unwrap();
    let fund = serde_json::from_value(json!({"kind": "fixed", "minor_units": 100})).unwrap();
    let ledger = &world.server.ledger;
    let set = ledger.set_emergency_fund(&world.alice, dollars, fund).await;
    set.unwrap();
    let budget = json!({"name": "Cafes", "category": cafes, "direction": "outflow",
                        "amount": {"minor_units": 100, "currency": "USD"}, "spending": "budget",
                        "schedule": {"type": "recurring", "every": 1, "unit": "months",
                                     "anchor_on": today}});
    created(world, full, "plan-items", budget).await
}

async fn plan_writes(world: &World, full: &SecretToken, category: CategoryId) -> Vec<Write> {
    use Needs::Area;
    use WriteArea::Plan;

    let due = world.server.clock.now().to_string()[..10].to_owned();
    let month = &due[..7];
    let bill = |name: &str| {
        json!({"name": name, "category": category, "direction": "outflow",
               "amount": {"minor_units": 100, "currency": "USD"},
               "schedule": {"type": "one_off", "on": due}})
    };
    let item = created(world, full, "plan-items", bill("Water")).await;
    let settlement = format!("plan-items/{item}/settlements/{month}");
    let cafes = overspent_budget(world, full, &due).await;
    let cover = json!({"from": {"kind": "emergency_fund"}, "to": cafes, "confirmed": true,
                       "amount": {"minor_units": 50, "currency": "USD"}});
    let made = created(world, full, "covers", cover.clone()).await;
    let (_, listed) = world
        .call(Method::GET, "/api/v1/bill-names", full, None)
        .await;
    let revision = listed["items"][0]["revision"].clone();
    let names = [json!({"words": "Water works", "sells_more": false, "state": "confirmed"})];
    let to_name = json!({"operations": [{"item": item, "revision": revision, "names": names}]});
    let bills = format!("/api/v1/bills?item={item}");
    let (_, listed) = world.call(Method::GET, &bills, full, None).await;
    let revision = &listed["plan_items"][0]["revision"];
    let answers = json!({"revision": revision, "answers": [{"due_on": due, "said": "skipped"}]});
    let bills = format!("plan-items/{item}/bills");
    vec![
        row("answerBills", Area(Plan), &format!("PUT {bills}"), answers),
        row(
            "undoBillAnswer",
            Area(Plan),
            &format!("DELETE {bills}/{due}"),
            None,
        ),
        row("setBillNames", Area(Plan), "PUT bill-names", to_name),
        row("createCover", Area(Plan), "POST covers", cover),
        row(
            "deleteCover",
            Area(Plan),
            &format!("DELETE covers/{made}"),
            None,
        ),
        row(
            "createPlanItem",
            Area(Plan),
            "POST plan-items",
            bill("Rent"),
        ),
        row(
            "updatePlanItem",
            Area(Plan),
            &format!("PATCH plan-items/{item}"),
            json!({"name": "Power"}),
        ),
        row(
            "settlePlanItem",
            Area(Plan),
            &format!("PUT {settlement}"),
            json!({"kind": "paid"}),
        ),
        row(
            "unsettlePlanItem",
            Area(Plan),
            &format!("DELETE {settlement}"),
            None,
        ),
        row(
            "updateFutureSettings",
            Area(Plan),
            "PATCH future/settings",
            json!({"growth_bp": 300}),
        ),
    ]
}

async fn transaction_writes(
    world: &World,
    full: &SecretToken,
    account: AccountId,
    other: AccountId,
) -> Vec<Write> {
    use Needs::{Area, Everything};
    use WriteArea::Review;

    let entry = |account: AccountId, amount: i64| {
        json!({"account": account, "posted_on": "2026-10-03", "minor_units": amount,
               "description": "moved"})
    };
    let mut entries = Vec::new();
    for (account, amount) in [(account, -500), (other, 500), (account, -600), (other, 600)] {
        entries.push(created(world, full, "transactions", entry(account, amount)).await);
    }
    let [out, into, unlinked_out, unlinked_into] = entries.as_slice() else {
        panic!("four entries");
    };
    let legs = json!({"outflow": out, "inflow": into});
    let link = created(world, full, "transfer-links", legs).await;
    let bank = world.connection(&[("Bank", None)]).await;
    let (flagged, _) = world.imported(bank, account, "flagged").await;
    let kept = world.transaction(account, 1, "kept").await;
    let (duplicate, record) = world.imported(bank, account, "duplicate").await;
    world.flag_duplicate(flagged, kept).await;
    // The area merges only a pair coffer asks about.
    world.flag_duplicate(duplicate, kept).await;
    let deleted = world.transaction(account, 2, "deleted").await;
    vec![
        row(
            "createTransaction",
            Everything,
            "POST transactions",
            entry(account, -7),
        ),
        row(
            "dismissDuplicate",
            Area(Review),
            &format!("POST transactions/{flagged}/dismiss-duplicate"),
            json!({"candidates": [kept]}),
        ),
        row(
            "mergeTransactions",
            Area(Review),
            &format!("POST transactions/{kept}/merge"),
            json!({"duplicate": duplicate}),
        ),
        row(
            "unmergeTransaction",
            Area(Review),
            &format!("POST transactions/{kept}/unmerge"),
            json!({"source": record}),
        ),
        row(
            "createTransferLink",
            Area(Review),
            "POST transfer-links",
            json!({"outflow": unlinked_out, "inflow": unlinked_into}),
        ),
        row(
            "removeTransferLink",
            Area(Review),
            &format!("DELETE transfer-links/{link}"),
            None,
        ),
        row(
            "deleteTransaction",
            Everything,
            &format!("DELETE transactions/{deleted}"),
            None,
        ),
    ]
}

async fn rule_writes(world: &World, full: &SecretToken, category: CategoryId) -> Vec<Write> {
    use Needs::Everything;

    let body = json!({"match_kind": "contains", "pattern": "shop", "category": category});
    let rule = created(world, full, "rules", body.clone()).await;
    vec![
        row("createRule", Everything, "POST rules", body),
        row(
            "updateRule",
            Everything,
            &format!("PATCH rules/{rule}"),
            json!({"pattern": "store"}),
        ),
        row(
            "applyRule",
            Everything,
            &format!("POST rules/{rule}/apply"),
            None,
        ),
        row(
            "undoRule",
            Everything,
            &format!("POST rules/{rule}/undo"),
            None,
        ),
        row(
            "deleteRule",
            Everything,
            &format!("DELETE rules/{rule}"),
            None,
        ),
    ]
}

/// On a connection and a provider account that don't exist: the refusal comes first.
fn connection_writes(account: AccountId) -> Vec<Write> {
    use Needs::Everything;

    let connection = format!("connections/{}", ConnectionId::new());
    let provider_account = format!("provider-accounts/{}", ProviderAccountId::new());
    vec![
        row(
            "createSimpleFinConnection",
            Everything,
            "POST connections/simplefin",
            json!({"label": "Bank", "setup_token": "made-up"}),
        ),
        row(
            "reconnectSimpleFin",
            Everything,
            &format!("POST {connection}/simplefin/reconnect"),
            json!({"setup_token": "made-up"}),
        ),
        row(
            "removeConnection",
            Everything,
            &format!("DELETE {connection}"),
            None,
        ),
        row(
            "bindProviderAccount",
            Everything,
            &format!("POST {provider_account}/bind"),
            json!({"account": account}),
        ),
        row(
            "unbindProviderAccount",
            Everything,
            &format!("POST {provider_account}/unbind"),
            json!({"account": account}),
        ),
        row(
            "createAccountForProviderAccount",
            Everything,
            &format!("POST {provider_account}/create-account"),
            json!({}),
        ),
        row(
            "dismissProviderAccount",
            Everything,
            &format!("POST {provider_account}/dismiss"),
            None,
        ),
        row(
            "restoreProviderAccount",
            Everything,
            &format!("POST {provider_account}/restore"),
            None,
        ),
    ]
}

async fn household_writes(world: &World, account: AccountId, category: CategoryId) -> Vec<Write> {
    use Needs::Everything;

    let goal = world.planned_item("Holiday", None, category, 100).await;
    vec![
        row(
            "createAccount",
            Everything,
            "POST accounts",
            json!({"name": "New", "kind": "savings", "currency": "EUR"}),
        ),
        row(
            "updateAccount",
            Everything,
            &format!("PATCH accounts/{account}"),
            json!({"name": "Renamed"}),
        ),
        row(
            "deletePlanItem",
            Everything,
            &format!("DELETE plan-items/{goal}"),
            None,
        ),
        row(
            "setManualRate",
            Everything,
            "PUT fx/manual-rates/USD/2026-10-01",
            json!({"rate": "1.1"}),
        ),
        row(
            "removeManualRate",
            Everything,
            "DELETE fx/manual-rates/USD/2026-10-01",
            None,
        ),
        row(
            "setEmergencyFund",
            Everything,
            "PUT household/emergency-funds/USD",
            json!({"kind": "fixed", "minor_units": 100}),
        ),
        row(
            "removeEmergencyFund",
            Everything,
            "DELETE household/emergency-funds/USD",
            None,
        ),
        row(
            "setCurrencyThresholds",
            Everything,
            "PUT household/thresholds/USD",
            json!({"auto_cover": 5_000}),
        ),
        row(
            "updateHouseholdSettings",
            Everything,
            "PATCH household/settings",
            json!({"default_horizon_months": 6}),
        ),
    ]
}
