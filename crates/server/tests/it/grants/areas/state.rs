//! The household's state against every operation of the API: each write moves it, and each
//! answer that carries it stands still while it does. Both walk the operations there are, so a
//! new one that would leave an old figure shown as current can't be forgotten.

use std::collections::BTreeSet;

use coffer_server::testkit::SoftAuthenticator;
use coffer_server::testkit::browser::Browser;
use jiff::SignedDuration;

use super::operations::Write;
use super::*;
use crate::grants::state::{Asked, app_code, ask, exchange, state_of, world_with_passkey};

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

/// Every write there is, each on something it can change.
async fn real_writes(world: &World, auth: &mut SoftAuthenticator, full: &str) -> Vec<Write> {
    let mut rows = writes(world).await;
    // The table's rule looks for this word once it was changed.
    let account = world.account("Shopping").await;
    world.transaction(account, 4, "A store").await;
    let code = app_code(&mut Browser::new(&world.server), auth).await;
    for real in on_real_things(world, full, &code).await {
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
    for row in real_writes(&world, &mut auth, full).await {
        let ended = row.operation == "endAppSession";
        let phone = match ended {
            true => world.phone(&mut auth).await,
            false => String::new(),
        };
        let before = state_of(&world, full).await;
        let by = if ended { &phone } else { full };
        let answer = ask(&world, row.method, &row.uri, by, &[], row.body.as_ref()).await;
        let moved = state_of(&world, full).await != before;
        let stores = row.needs != Needs::PersistsNothing;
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
}

/// Where each `GET` of the document is asked, on what the household holds.
async fn reads(world: &World, full: &str) -> Vec<(String, String)> {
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
            ("{item_id}", first("/api/v1/plan-items").await),
            ("{provider_account_id}", provider_account.clone()),
            ("{rule_id}", first("/api/v1/rules").await),
            ("{transaction_id}", first("/api/v1/transactions").await),
            ("{transfer_link_id}", link.clone()),
        ] {
            uri = uri.replace(name, &id);
        }
        uri.push_str(&match operation {
            "getFxRates" => format!("?currency=USD&from={month}&to={day}"),
            "getPlanVsActual" => format!("?from={}", &month[..7]),
            "getSpending" => format!("?from={year}&to={day}"),
            "getSpendingComparison" => "?span=month".to_owned(),
            _ => String::new(),
        });
        reads.push((operation.to_owned(), uri));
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
    for by in [agent, &phone] {
        for (operation, uri) in &reads {
            let at = async |instant| {
                clock.set(instant);
                ask(&world, Method::GET, uri, by, &[], None).await
            };
            let first: Asked = at(midnight).await;
            let last = at(midnight + SignedDuration::from_mins(23 * 60 + 58)).await;
            let refused = match operation.as_str() {
                "getMe" => by != agent,
                "getAppSession" => by == agent,
                _ => false,
            };
            if first.status.is_success() == refused {
                wrong.push(format!("{operation}: {} {}", first.status, first.body));
            }
            if refused {
                continue;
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
    }
    assert_eq!(wrong, Vec::<String>::new());
    assert!(changing.contains("listConnections"), "the clock shows");
    assert_eq!(
        untagged,
        BTreeSet::from([
            "getAppSession",
            "getOpenApi",
            "getServer",
            "listConnections"
        ])
    );
}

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
            if method == "get" && !tagged {
                without.insert(name.to_owned());
            }
        }
    }
    let known = [
        "getAppSession",
        "getOpenApi",
        "getServer",
        "listConnections",
    ];
    assert_eq!(without, known.map(str::to_owned).into());
}
