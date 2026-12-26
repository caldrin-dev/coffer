//! The tools that settle whether two transactions are one. Each changes what it is called on, so
//! the tool and the API each get a pair of their own, alike but for the ids.

use std::collections::BTreeMap;

use axum::http::{Method, StatusCode};
use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{ConnectionId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, TransactionFlag, TransactionOrigin};
use coffer_store::{ImportedFields, NewSource, NewTransaction, ProviderAccountUpsert};
use jiff::civil::date;
use serde_json::{Value, json};

use super::{Answer, Case, Household, api, get, household, id, tool};

/// The tools whose answers name what each pair is made of.
pub(super) const ANSWER_WITH_IDS: [&str; 4] = [
    "merge_transactions",
    "unmerge_transaction",
    "dismiss_duplicate",
    "create_transfer_link",
];

/// A transaction reported by a bank on `account`, with its record's id.
async fn reported(household: &Household, account: &str) -> (String, String) {
    let server = &household.server;
    let connection: ConnectionId = household.banks[0].parse().unwrap();
    let now = server.clock.now();
    let posted_on = date(2026, 10, 8);
    let currency = Currency::parse("USD").unwrap();
    let description = Description::from_provider("CORNER SHOP");
    let mut tx = server.store.begin().await.unwrap();
    let feed = tx
        .upsert_provider_account(ProviderAccountUpsert {
            connection,
            provider_account_id: "feed".to_owned(),
            name: "Feed".to_owned(),
            institution: None,
            currency_raw: "USD".to_owned(),
            kind_hint: Some(AccountKind::Checking),
            balance: None,
            seen_at: now,
        })
        .await
        .unwrap();
    let transaction = tx
        .insert_transaction(NewTransaction {
            origin: TransactionOrigin::Imported,
            account: account.parse().unwrap(),
            posted_on,
            transacted_on: None,
            pending: false,
            amount_minor: -2_500,
            currency,
            raw_description: description.clone(),
            imported_payee: None,
            memo: None,
            buyer: None,
            notes: None,
            created_at: now,
        })
        .await
        .unwrap()
        .id;
    let source = tx
        .insert_source(NewSource {
            connection,
            provider_account: feed.id,
            dated_in: None,
            transacted_in: None,
            currency: Some(currency),
            provider_txn_id: transaction.to_string(),
            replaces: None,
            transaction: Some(transaction),
            fields: ImportedFields {
                posted_on,
                transacted_on: None,
                pending: false,
                amount_minor: -2_500,
                description,
                payee: None,
                memo: None,
                buyer: None,
            },
            amount_raw: "-25.00".to_owned(),
            seen_at: now,
        })
        .await
        .unwrap()
        .id;
    tx.commit().await.unwrap();
    (transaction.to_string(), source.to_string())
}

/// What one side, the tool or the API, is called on.
struct Pairs {
    kept: String,
    duplicate: String,
    record: String,
    flagged: String,
    other: String,
    outflow: String,
    inflow: String,
}

async fn pairs(household: &Household, savings: &str) -> Pairs {
    let entered = async |account: &str, amount: i64| {
        let new = json!({"account": account, "posted_on": "2026-10-08", "minor_units": amount,
                         "description": "Entered"});
        let uri = "/api/v1/transactions";
        let (server, write) = (&household.server, &household.write);
        let (status, made) = api(server, write, Method::POST, uri, Some(&new)).await;
        assert_eq!(status, StatusCode::CREATED);
        id(&made)
    };
    // An account of its own: coffer asks about any two alike on one.
    let new = json!({"name": "Shopping", "kind": "checking", "currency": "USD"});
    let (server, write) = (&household.server, &household.write);
    let (status, made) = api(server, write, Method::POST, "/api/v1/accounts", Some(&new)).await;
    assert_eq!(status, StatusCode::CREATED);
    let account = id(&made);
    let (duplicate, record) = reported(household, &account).await;
    let (flagged, _) = reported(household, &account).await;
    let pairs = Pairs {
        kept: entered(&account, -2_500).await,
        duplicate,
        record,
        flagged,
        other: entered(&account, -2_500).await,
        outflow: entered(&account, -7_700).await,
        inflow: entered(savings, 7_700).await,
    };
    let [flagged, other]: [TransactionId; 2] =
        [&pairs.flagged, &pairs.other].map(|id| id.parse().unwrap());
    let mut tx = household.server.store.begin().await.unwrap();
    tx.set_flag(flagged, TransactionFlag::PossibleDuplicate, true)
        .await
        .unwrap();
    tx.add_duplicate_candidates(flagged, &[other])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    pairs
}

/// A merge taken back, a flag dismissed and a transfer linked and unlinked.
pub(super) async fn pair_cases(household: &Household) -> Vec<Case> {
    let (server, write) = (&household.server, &household.write);
    let savings = json!({"name": "Savings", "kind": "savings", "currency": "USD"});
    let uri = "/api/v1/accounts";
    let (status, savings) = api(server, write, Method::POST, uri, Some(&savings)).await;
    assert_eq!(status, StatusCode::CREATED);
    let savings = id(&savings);
    let tool = pairs(household, &savings).await;
    let over_api = pairs(household, &savings).await;
    let mut links = Vec::new();
    for _ in 0..2 {
        let pair = pairs(household, &savings).await;
        let legs = json!({"outflow": pair.outflow, "inflow": pair.inflow});
        let uri = "/api/v1/transfer-links";
        let (status, link) = api(server, write, Method::POST, uri, Some(&legs)).await;
        assert_eq!(status, StatusCode::CREATED);
        links.push(id(&link));
    }
    let post = |tool, arguments: Value, uri: String, body: Value| Case {
        tool,
        arguments,
        method: Method::POST,
        uri,
        body: Some(body),
    };
    let on = |id: &str, operation: &str| format!("/api/v1/transactions/{id}/{operation}");
    vec![
        get(
            "list_transfer_candidates",
            json!({"transaction_id": tool.outflow}),
            &on(&tool.outflow, "transfer-candidates"),
        ),
        post(
            "merge_transactions",
            json!({"transaction_id": tool.kept, "duplicate": tool.duplicate}),
            on(&over_api.kept, "merge"),
            json!({"duplicate": over_api.duplicate}),
        ),
        post(
            "unmerge_transaction",
            json!({"transaction_id": tool.kept, "source": tool.record}),
            on(&over_api.kept, "unmerge"),
            json!({"source": over_api.record}),
        ),
        post(
            "dismiss_duplicate",
            json!({"transaction_id": tool.flagged, "candidates": [tool.other]}),
            on(&over_api.flagged, "dismiss-duplicate"),
            json!({"candidates": [over_api.other]}),
        ),
        post(
            "create_transfer_link",
            json!({"outflow": tool.outflow, "inflow": tool.inflow}),
            "/api/v1/transfer-links".to_owned(),
            json!({"outflow": over_api.outflow, "inflow": over_api.inflow}),
        ),
        Case {
            tool: "remove_transfer_link",
            arguments: json!({"transfer_link_id": links[0]}),
            method: Method::DELETE,
            uri: format!("/api/v1/transfer-links/{}", links[1]),
            body: None,
        },
    ]
}

/// What a call named, each id with the name of its argument.
#[derive(Default)]
pub(super) struct Named(BTreeMap<String, String>);

impl Named {
    /// What the tool of `case` is called on.
    pub(super) fn by_tool(case: &Case) -> Self {
        let mut named = Self::default();
        named.add(&case.arguments);
        named
    }

    /// What the API is called on: the id in the path is the tool's `transaction_id`.
    pub(super) fn by_api(case: &Case) -> Self {
        let mut named = Self::default();
        let path = case.uri.split('/').find(|part| is_id(part));
        named.add(&json!({"transaction_id": path}));
        named.add(case.body.as_ref().unwrap_or(&Value::Null));
        named
    }

    fn add(&mut self, arguments: &Value) {
        for (name, value) in arguments.as_object().into_iter().flatten() {
            let ids = value
                .as_array()
                .map_or(std::slice::from_ref(value), Vec::as_slice);
            for id in ids.iter().filter_map(Value::as_str).filter(|id| is_id(id)) {
                self.0.insert(id.to_owned(), format!("the {name}"));
            }
        }
    }
}

fn is_id(text: &str) -> bool {
    text.parse::<TransactionId>().is_ok()
}

/// `answer` with each id replaced by what it is to the call: the argument that `named` it, or
/// which of the others it is, in the order they are met, so one id in two places stays one.
/// Each `revision`, which is made from ids, is left out.
pub(super) fn with_roles(answer: Answer, named: Named) -> Answer {
    fn replace(value: &mut Value, roles: &mut BTreeMap<String, String>) {
        match value {
            Value::Object(members) => {
                members.remove("revision");
                members.values_mut().for_each(|value| replace(value, roles));
            }
            Value::Array(items) => items.iter_mut().for_each(|value| replace(value, roles)),
            Value::String(text) if is_id(text) => {
                let next = format!("another, {}", roles.len());
                let role = roles.entry(text.clone()).or_insert(next);
                *value = json!(role);
            }
            _ => {}
        }
    }
    let Named(mut roles) = named;
    match answer {
        Answer::Value(mut value) => {
            replace(&mut value, &mut roles);
            Answer::Value(value)
        }
        refused @ Answer::Problem(_) => refused,
    }
}

/// An un-merge sent again with its key answers what it answered, over MCP and the API alike,
/// and the key answers for no other transaction.
#[tokio::test]
async fn a_repeated_unmerge_answers_the_transaction_it_made() {
    let household = household().await;
    let (server, write) = (&household.server, &household.write);
    let savings = json!({"name": "Savings", "kind": "savings", "currency": "USD"});
    let uri = "/api/v1/accounts";
    let (status, savings) = api(server, write, Method::POST, uri, Some(&savings)).await;
    assert_eq!(status, StatusCode::CREATED);
    let savings = id(&savings);
    let (one, other) = (
        pairs(&household, &savings).await,
        pairs(&household, &savings).await,
    );
    for pair in [&one, &other] {
        let uri = format!("/api/v1/transactions/{}/merge", pair.kept);
        let body = json!({"duplicate": pair.duplicate});
        let (status, _) = api(server, write, Method::POST, &uri, Some(&body)).await;
        assert_eq!(status, StatusCode::OK);
    }
    let unmerge = async |pair: &Pairs| {
        let arguments = json!({"transaction_id": pair.kept, "source": pair.record,
                               "idempotency_key": "take-it-back"});
        tool(server, write, "unmerge_transaction", arguments).await
    };

    let Answer::Value(made) = unmerge(&one).await else {
        panic!("the first un-merge is made");
    };
    assert!(made["id"] != one.kept, "a transaction of its own");
    assert_eq!(made["sources"][0]["id"], one.record.as_str());
    let uri = format!("/api/v1/transactions/{}", made["id"].as_str().unwrap());
    let (_, stored) = api(server, write, Method::GET, &uri, None).await;
    // The answer says one thing more than the transaction: where its orders stayed.
    let mut expected = stored;
    expected["orders_stayed_on"] = Value::Null;
    assert!(expected == made, "the one stored");
    assert!(unmerge(&one).await == Answer::Value(made), "the same again");

    let Answer::Problem(refused) = unmerge(&other).await else {
        panic!("a key answers for one transaction");
    };
    assert_eq!(refused["code"], "idempotency_key_reuse");
    let uri = format!("/api/v1/transactions/{}", other.kept);
    let (_, untouched) = api(server, write, Method::GET, &uri, None).await;
    assert_eq!(untouched["sources"][0]["id"], other.record.as_str());
}

/// The tool passes on both revisions: a person's change to either since it was read stops it.
#[tokio::test]
async fn a_merge_at_a_stale_revision_is_refused() {
    let household = household().await;
    let (server, write) = (&household.server, &household.write);
    let savings = json!({"name": "Savings", "kind": "savings", "currency": "USD"});
    let uri = "/api/v1/accounts";
    let (_, savings) = api(server, write, Method::POST, uri, Some(&savings)).await;
    let pair = pairs(&household, &id(&savings)).await;
    for changed in [&pair.kept, &pair.duplicate] {
        let arguments = json!({
            "transaction_id": pair.kept,
            "duplicate": pair.duplicate,
            "discard_duplicate_state": true,
            "expected_revision": revision(&household, &pair.kept).await,
            "expected_duplicate_revision": revision(&household, &pair.duplicate).await,
        });
        let uri = format!("/api/v1/transactions/{changed}");
        let note = json!({"notes": "written since"});
        let (status, _) = api(server, write, Method::PATCH, &uri, Some(&note)).await;
        assert_eq!(status, StatusCode::OK);

        let answer = tool(server, write, "merge_transactions", arguments).await;

        let Answer::Problem(refused) = answer else {
            panic!("a stale revision must be refused");
        };
        assert_eq!(refused["code"], "conflict");
        let stale = json!([{"kind": "transaction", "id": changed}]);
        assert!(refused["stale"] == stale, "the agent isn't told which");
    }
}

/// The `revision` of a transaction as the household's admin reads it.
pub(super) async fn revision(household: &Household, transaction: &str) -> Value {
    let uri = format!("/api/v1/transactions/{transaction}");
    let (server, admin) = (&household.server, &household.admin);
    let (_, read) = api(server, admin, Method::GET, &uri, None).await;
    read["revision"].clone()
}
