//! The household's state against every operation of the API: each write moves it, and each
//! answer that carries it stands still while it does. Both walk the operations there are, so a
//! new one that would leave an old figure shown as current can't be forgotten.

use std::collections::BTreeSet;

use coffer_domain::agent_activity::named;
use coffer_server::testkit::SoftAuthenticator;
use coffer_server::testkit::phone::app_code;
use jiff::SignedDuration;

use super::operations::Write;
use super::*;
use crate::grants::state::{Asked, ask, exchange, state_of, world_with_passkey};

/// The rows of `operations.rs` that name something made up, as they are on something real.
async fn on_real_things(world: &World, full: &str, code: &str) -> Vec<Write> {
    let row = |operation, method: Method, path: String, body: Option<Value>| Write {
        operation,
        needs: Needs::Everything,
        method,
        uri: format!("/api/v1/{path}"),
        body,
    };
    let simplefin = json!({"label": "Bank", "setup_token": "made-up"});
    let mut connections = Vec::new();
    for _ in 0..2 {
        let uri = "/api/v1/connections/simplefin";
        let made = ask(world, Method::POST, uri, full, &[], Some(&simplefin)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
        connections.push(s(made.json()["id"].as_str().unwrap()));
    }
    let (bound, free) = (world.account("Bound").await, world.account("Free").await);
    let reported = [
        ("Bind", None),
        ("Unbind", Some(bound)),
        ("New", None),
        ("Dismiss", None),
        ("Restore", None),
    ];
    let reporting = world.connection(&reported).await;
    let listed = world.server.store.list_provider_accounts(Some(reporting));
    let listed = listed.await.unwrap();
    let on = |name: &str, act: &str| {
        let account = listed.iter().find(|account| account.name == name).unwrap();
        format!("provider-accounts/{}/{act}", account.id)
    };
    let uri = format!("/api/v1/{}", on("Restore", "dismiss"));
    let dismissed = ask(world, Method::POST, &uri, full, &[], None).await;
    assert!(dismissed.status.is_success(), "{}", dismissed.body);
    vec![
        // The table sets the target it has already, which changes nothing.
        row(
            "setEmergencyFund",
            Method::PUT,
            "household/emergency-funds/USD".to_owned(),
            Some(json!({"kind": "fixed", "minor_units": 200})),
        ),
        row(
            "createSimpleFinConnection",
            Method::POST,
            "connections/simplefin".to_owned(),
            Some(simplefin),
        ),
        row(
            "reconnectSimpleFin",
            Method::POST,
            format!("connections/{}/simplefin/reconnect", connections[0]),
            Some(json!({"setup_token": "made-up"})),
        ),
        row(
            "removeConnection",
            Method::DELETE,
            format!("connections/{}", connections[1]),
            None,
        ),
        row(
            "bindProviderAccount",
            Method::POST,
            on("Bind", "bind"),
            Some(json!({"account": free})),
        ),
        row(
            "unbindProviderAccount",
            Method::POST,
            on("Unbind", "unbind"),
            Some(json!({"account": bound})),
        ),
        row(
            "createAccountForProviderAccount",
            Method::POST,
            on("New", "create-account"),
            Some(json!({})),
        ),
        row(
            "dismissProviderAccount",
            Method::POST,
            on("Dismiss", "dismiss"),
            None,
        ),
        row(
            "restoreProviderAccount",
            Method::POST,
            on("Restore", "restore"),
            None,
        ),
        row(
            "createAppSession",
            Method::POST,
            "app-sessions".to_owned(),
            Some(exchange(code)),
        ),
    ]
}

/// An Apple Card file with one purchase, and what importing it into a new card would do.
async fn statement(world: &World, wording: &str, into: &Target) -> (String, String) {
    let header =
        "Transaction Date,Clearing Date,Description,Merchant,Type,Amount (USD),Purchased By";
    let text = format!("{header}\n01/02/2027,01/03/2027,{wording},,Purchase,4.51,\n");
    let statements = world.server.app_state().statements;
    let preview = statements.preview(&world.alice, &APPLE_CARD, text.as_bytes(), Some(into));
    let plan = preview.await.unwrap().plan;
    (text, plan)
}

/// The operations on statements: one to import, and one that was imported.
async fn on_statements(world: &World) -> Vec<Write> {
    let new = |name: &str| Target::New { name: name.into() };
    let into = new("Kiosk card");
    let (text, plan) = statement(world, "KIOSK", &into).await;
    let request = ImportRequest {
        operation: StatementOperationId::new(),
        plan: &plan,
        content: text.as_bytes(),
        into,
    };
    let statements = world.server.app_state().statements;
    let done = statements.import(&world.alice, &APPLE_CARD, &request).await;
    let import = done.unwrap().receipt.id;
    let undo = statements.undo_preview(&world.alice, import).await.unwrap();
    let (text, plan) = statement(world, "BAKERY", &new("Card")).await;
    let row = |operation, path: String, body| Write {
        operation,
        needs: Needs::Person,
        method: Method::POST,
        uri: format!("/api/v1/statement-imports{path}"),
        body: Some(body),
    };
    vec![
        row(
            "previewStatementImport",
            "/preview".to_owned(),
            json!({"content": &text}),
        ),
        row(
            "importStatement",
            String::new(),
            json!({"operation": StatementOperationId::new(), "plan": plan, "content": &text,
                   "into": {"new_account": {"name": "Card"}}}),
        ),
        row(
            "undoStatementImport",
            format!("/{import}/undo"),
            json!({"plan": undo.plan}),
        ),
    ]
}

/// Every write there is, each on something it can change.
pub(super) async fn real_writes(
    world: &World,
    auth: &mut SoftAuthenticator,
    full: &str,
) -> Vec<Write> {
    let mut rows = writes(world).await;
    // The table's rule looks for this word once it was changed.
    let account = world.account("Shopping").await;
    world.transaction(account, 4, "A store").await;
    let code = app_code(&world.server, auth, "alice").await;
    let mut real = on_real_things(world, full, &code).await;
    real.extend(on_statements(world).await);
    for real in real {
        let made_up = rows.iter_mut().find(|row| row.operation == real.operation);
        *made_up.unwrap() = real;
    }
    rows
}

#[tokio::test]
async fn every_write_moves_the_state() {
    let (world, mut auth) = world_with_passkey().await;
    let full = world.token_with(TokenAreas::Everything).await;
    let full = full.expose_secret();
    let mut wrong = Vec::new();
    let rows = real_writes(&world, &mut auth, full).await;
    let (phone, ending) = (world.phone(&mut auth).await, world.phone(&mut auth).await);
    for row in rows {
        let ends = row.operation == "endAppSession";
        let before = state_of(&world, &phone).await;
        let is_for_people = row.needs == Needs::Person;
        if is_for_people {
            let (method, body) = (row.method.clone(), row.body.as_ref());
            let refused = ask(&world, method, &row.uri, full, &[], body).await;
            let stands = state_of(&world, &phone).await == before;
            if refused.status != StatusCode::FORBIDDEN || !stands {
                wrong.push(format!("{}: an agent did it", row.operation));
            }
        }
        let by: &str = match (ends, is_for_people) {
            (true, _) => &ending,
            (_, true) => &phone,
            _ => full,
        };
        let answer = ask(&world, row.method, &row.uri, by, &[], row.body.as_ref()).await;
        let moved = state_of(&world, &phone).await != before;
        let only_asks = row.operation == "previewStatementImport";
        let stores = row.needs != Needs::PersistsNothing && !only_asks;
        if !answer.status.is_success() {
            wrong.push(format!(
                "{}: {} {}",
                row.operation, answer.status, answer.body
            ));
        } else if moved != stores {
            wrong.push(format!("{}: moved is {moved}", row.operation));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());

    // Every operation was just done by an agent, so these are the entries agents can cause.
    let mut uri = "/api/v1/audit?limit=200".to_owned();
    let mut unnamed = BTreeSet::new();
    loop {
        let page = ask(&world, Method::GET, &uri, full, &[], None).await.json();
        for entry in page["items"].as_array().unwrap() {
            let action = entry["action"].as_str().unwrap();
            if entry["actor"]["agent"].is_string() && named(action).is_none() {
                unnamed.insert(action.to_owned());
            }
        }
        let Some(next) = page["next"].as_str() else {
            break;
        };
        uri = format!("/api/v1/audit?limit=200&after={next}");
    }
    let none = BTreeSet::new();
    assert_eq!(unnamed, none, "say what each counts as in agent_activity");
}

use coffer_domain::ids::StatementOperationId;
use coffer_server::statement::APPLE_CARD;
use coffer_server::sync::statements::{ImportRequest, Target};

/// Where each `GET` of the document is asked, on what the household holds.
async fn reads(world: &World, full: &str) -> Vec<(String, String)> {
    let statements = world.server.app_state().statements;
    let imports = statements.list(&world.alice, &PageRequest::default()).await;
    let import = imports.unwrap().items[0].id.to_string();
    let first = async |uri: &str| {
        let list = ask(world, Method::GET, uri, full, &[], None).await.json();
        let items = list.as_array().or_else(|| list["items"].as_array());
        let items = items.unwrap_or_else(|| panic!("{uri} is no list: {list}"));
        items[0]["id"].as_str().unwrap().to_owned()
    };
    let day = "2027-01-15";
    let (month, year) = ("2027-01-01", "2026-02-01");
    // Only a bound one has an unbind to preview.
    let uri = "/api/v1/provider-accounts";
    let listed = ask(world, Method::GET, uri, full, &[], None).await.json();
    let listed = listed.as_array().or_else(|| listed["items"].as_array());
    let mut listed = listed.unwrap().iter();
    let bound = listed.find(|one| one["account"].is_string()).unwrap();
    let provider_account = bound["id"].as_str().unwrap().to_owned();
    let connection = first("/api/v1/connections").await;
    let link = {
        let (one, two) = (world.account("Out").await, world.account("In").await);
        let mut legs = Vec::new();
        for (account, amount) in [(one, -900), (two, 900)] {
            let entry = json!({"account": account, "posted_on": "2026-10-03",
                               "minor_units": amount, "description": "moved"});
            let uri = "/api/v1/transactions";
            let made = ask(world, Method::POST, uri, full, &[], Some(&entry)).await;
            legs.push(made.json()["id"].as_str().unwrap().to_owned());
        }
        let legs = json!({"outflow": legs[0], "inflow": legs[1]});
        let uri = "/api/v1/transfer-links";
        let made = ask(world, Method::POST, uri, full, &[], Some(&legs)).await;
        made.json()["id"].as_str().unwrap().to_owned()
    };
    let rule = json!({"match_kind": "contains", "pattern": "store",
                      "category": ask(world, Method::GET, "/api/v1/rules", full, &[], None)
                          .await
                          .json()["items"][0]["category"]});
    let made = ask(world, Method::POST, "/api/v1/rules", full, &[], Some(&rule)).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);

    let document = serde_json::to_value(document()).unwrap();
    let mut reads = Vec::new();
    for (path, item) in document["paths"].as_object().unwrap() {
        let Some(operation) = item["get"]["operationId"].as_str() else {
            continue;
        };
        let mut uri = path.clone();
        for (name, id) in [
            ("{account_id}", first("/api/v1/accounts").await),
            ("{connection_id}", connection.clone()),
            ("{import_id}", import.clone()),
            ("{item_id}", first("/api/v1/plan-items").await),
            ("{provider_account_id}", provider_account.clone()),
            ("{rule_id}", first("/api/v1/rules").await),
            ("{transaction_id}", first("/api/v1/transactions").await),
            ("{transfer_link_id}", link.clone()),
        ] {
            uri = uri.replace(name, &id);
        }
        let asked = match operation {
            "getAgentActivity" => format!("{uri}?from={month}&to={day}"),
            "getFxRates" => format!("{uri}?currency=USD&from={month}&to={day}"),
            "getPlanVsActual" => format!("{uri}?from={}", &month[..7]),
            "getSpending" => format!("{uri}?from={year}&to={day}"),
            "getSpendingComparison" => format!("{uri}?span=month"),
            _ => uri,
        };
        reads.push((operation.to_owned(), asked));
    }
    reads
}

/// The household's day runs from its first minute to its last with nothing written. The data
/// has times still to come, as a clock corrected backwards leaves.
#[tokio::test]
async fn an_answer_with_a_tag_stands_still_all_day() {
    let (world, mut auth) = world_with_passkey().await;
    let agent = world.token_with(TokenAreas::Everything).await;
    let agent = agent.expose_secret();
    let clock = &world.server.clock;
    let today = clock.now();
    clock.advance(SignedDuration::from_hours(30));
    for row in real_writes(&world, &mut auth, agent).await {
        if row.operation != "endAppSession" {
            ask(&world, row.method, &row.uri, agent, &[], row.body.as_ref()).await;
        }
    }
    let connection = world.connection(&[("Late", None)]).await;
    world.fail_connection(connection, "down").await;
    let phone = world.phone(&mut auth).await;
    let reads = reads(&world, agent).await;

    let midnight = "2027-01-15T00:00:30Z".parse().unwrap();
    assert!(today > midnight, "the test's day");
    let mut changing = BTreeSet::new();
    let mut untagged = BTreeSet::new();
    let mut wrong = Vec::new();
    for (operation, uri) in &reads {
        let at = async |instant| {
            clock.set(instant);
            ask(&world, Method::GET, uri, &phone, &[], None).await
        };
        let first: Asked = at(midnight).await;
        let last = at("2027-01-15T23:59:59Z".parse().unwrap()).await;
        for answer in [&first, &last] {
            // The one read that refuses the app.
            if answer.status.is_success() == (operation == "getMe") {
                wrong.push(format!("{operation}: {} {}", answer.status, answer.body));
            }
        }
        let same = first.body == last.body;
        if !same {
            changing.insert(operation.as_str());
        }
        match (first.tag(), last.tag()) {
            (None, None) => {
                untagged.insert(operation.as_str());
                if first.header("cache-control") != "no-store" {
                    wrong.push(format!("{operation}: may be stored"));
                }
            }
            (one, two) if one == two && same => {}
            _ => wrong.push(format!("{operation}: changed under a tag")),
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    assert!(changing.contains("listConnections"), "the clock shows");
    assert_eq!(untagged, BTreeSet::from(UNTAGGED));
}

/// The reads whose answers have no tag for the app: what follows the clock, what takes no
/// credential, and what refuses it.
const UNTAGGED: [&str; 5] = [
    "getAppSession",
    "getMe",
    "getOpenApi",
    "getServer",
    "listConnections",
];

/// The document says which answers carry the tag, and which don't.
#[tokio::test]
async fn the_document_names_the_answers_with_a_tag() {
    let document = serde_json::to_value(document()).unwrap();
    let mut without = BTreeSet::new();
    for item in document["paths"].as_object().unwrap().values() {
        for (method, operation) in item.as_object().unwrap() {
            let responses = &operation["responses"];
            let tagged = responses["200"]["headers"]["ETag"].is_object();
            let name = operation["operationId"].as_str().unwrap();
            assert!(method == "get" || !tagged, "{name}");
            let sent = operation["parameters"].as_array().into_iter().flatten();
            let mut sent = sent.filter(|one| one["name"] == "If-None-Match");
            let takes_it = sent.next().is_some_and(|one| one["in"] == "header");
            assert_eq!(takes_it, tagged, "{name}");
            assert_eq!(sent.next(), None, "{name}: named once");
            if method == "get" && !tagged {
                without.insert(name.to_owned());
            }
        }
    }
    assert_eq!(without, UNTAGGED.map(str::to_owned).into());
}
