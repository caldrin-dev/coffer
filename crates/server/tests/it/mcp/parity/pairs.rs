//! The tools that settle whether two transactions are one. Each changes what it is called on, so
//! the tool and the API each get a pair of their own, alike but for the ids.

use axum::http::{Method, StatusCode};
use coffer_domain::accounts::AccountKind;
use coffer_domain::ids::{ConnectionId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Description, TransactionFlag, TransactionOrigin};
use coffer_store::{ImportedFields, NewSource, NewTransaction, ProviderAccountUpsert};
use jiff::civil::date;
use serde_json::{Value, json};

use super::{Answer, Case, Household, api, get, id};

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

/// `answer` with each id, and each `revision`, which is made from them, left out.
pub(super) fn without_ids(answer: Answer) -> Answer {
    fn strip(value: &mut Value) {
        match value {
            Value::Object(members) => {
                members.remove("revision");
                members.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            Value::String(text) if text.parse::<TransactionId>().is_ok() => {
                *value = json!("an id");
            }
            _ => {}
        }
    }
    match answer {
        Answer::Value(mut value) => {
            strip(&mut value);
            Answer::Value(value)
        }
        refused @ Answer::Problem(_) => refused,
    }
}
