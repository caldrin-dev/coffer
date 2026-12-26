//! The tools about bills and buyers: that each answers as its operation does, that a member's word
//! stands whichever an agent tries, and how long a page of bills is. The tool and the API each say
//! something of a bill, a name and an account of their own, alike but for the ids.

use axum::http::{Method, StatusCode};
use coffer_domain::buyers::BuyerIs;
use coffer_domain::identity::{Actor, Role, Via};
use coffer_domain::ids::MemberId;
use coffer_domain::money::Currency;
use coffer_domain::time::Clock as _;
use coffer_domain::transactions::{Buyer, Description, TransactionOrigin};
use coffer_server::ledger::buyers::{HeldFrom, HoldersChange};
use coffer_store::NewTransaction;
use jiff::civil::date;
use serde_json::{Value, json};

use super::{Answer, Case, Household, api, get, id, tool};

/// The tools whose answers name what each side has of its own.
pub(super) const ANSWER_WITH_PLACES: [&str; 4] = [
    "answer_bills",
    "undo_bill_answer",
    "set_buyer",
    "set_account_holders",
];

/// The day of each side's one bill, this month and still to come.
const DUE: &str = "2027-01-20";
/// What `list_transactions` may take when it isn't told how many to answer, and at most.
const DEFAULT_PAGE_LIMIT: usize = 30_000;
const LONGEST_PAGE_LIMIT: usize = 85_000;

/// `answer` without what the two sides don't share: names, ids, digests and times.
pub(super) fn without_places(answer: Answer) -> Answer {
    fn strip(value: &mut Value) {
        match value {
            Value::Object(members) => {
                for one in ["item", "revision", "candidate", "account", "at", "name"] {
                    members.remove(one);
                }
                members.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    match answer {
        Answer::Value(mut value) => {
            strip(&mut value);
            Answer::Value(value)
        }
        // Each side is refused for an item of its own, so only the kind of what is stale is shared.
        Answer::Problem(mut refused) => {
            for one in refused["stale"].as_array_mut().into_iter().flatten() {
                assert!(one["id"].take().is_string(), "doesn't say which is stale");
            }
            Answer::Problem(refused)
        }
    }
}

/// What one side, the tool or the API, says something of.
struct Side {
    item: String,
    revision: Value,
    candidate: Value,
    account: String,
}

async fn made(household: &Household, uri: &str, body: Value) -> String {
    let (server, write) = (&household.server, &household.write);
    let (status, made) = api(server, write, Method::POST, uri, Some(&body)).await;
    assert_eq!(status, StatusCode::CREATED, "{uri}");
    id(&made)
}

/// A bill, and an account with a purchase whose bank says that `name` made it.
async fn side(household: &Household, name: &str) -> Side {
    let (server, write) = (&household.server, &household.write);
    let bill = json!({"name": name, "category": household.category, "direction": "outflow",
                      "amount": {"minor_units": 7_700, "currency": "USD"},
                      "schedule": {"type": "one_off", "on": DUE}});
    let item = made(household, "/api/v1/plan-items", bill).await;
    let card = json!({"name": name, "kind": "checking", "currency": "USD"});
    let account = made(household, "/api/v1/accounts", card).await;
    let mut tx = server.store.begin().await.unwrap();
    tx.insert_transaction(NewTransaction {
        origin: TransactionOrigin::Imported,
        account: account.parse().unwrap(),
        posted_on: date(2026, 10, 3),
        transacted_on: None,
        pending: false,
        amount_minor: -2_500,
        currency: Currency::parse("USD").unwrap(),
        raw_description: Description::from_provider("CORNER SHOP"),
        imported_payee: None,
        memo: None,
        buyer: Some(Buyer::parse(name).unwrap()),
        notes: None,
        created_at: server.clock.now(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let uri = format!("/api/v1/bills?item={item}");
    let (_, bills) = api(server, write, Method::GET, &uri, None).await;
    let (_, look) = api(server, write, Method::GET, "/api/v1/needs-a-look", None).await;
    let entries = look["entries"].as_array().unwrap();
    let unknown = entries.iter().find(|one| one["name"] == name).unwrap();
    let mut places = unknown["candidates"].as_array().unwrap().iter();
    let place = places.find(|one| one["account"] == json!(account)).unwrap();
    Side {
        item,
        revision: bills["plan_items"][0]["revision"].clone(),
        candidate: place["id"].clone(),
        account,
    }
}

/// Alice says of each of `side`'s three what no agent may change, signed in herself.
async fn said_by_alice(household: &Household, side: &Side) {
    let member: MemberId = household.member.parse().unwrap();
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(coffer_server::testkit::session_of(member)),
    };
    let ledger = &household.server.ledger;
    let said = json!({"answers": [{"due_on": DUE, "said": "skipped"}]});
    let said = serde_json::from_value(said).unwrap();
    let item = side.item.parse().unwrap();
    ledger.answer_bills(&alice, item, &said).await.unwrap();
    let candidate = side.candidate.as_str().unwrap();
    let theirs = Some(BuyerIs::Member(member));
    let answered = ledger.answer_buyer(&alice, candidate, theirs, None).await;
    answered.unwrap();
    let held = HoldersChange::Held {
        members: [member].into(),
        from: HeldFrom::TheStart,
    };
    let account = side.account.parse().unwrap();
    let held = ledger.set_holders(&alice, account, held, &[]).await;
    held.unwrap();
}

/// Each of the four is refused with the member's word in the way, and nothing they said changes.
#[tokio::test]
async fn a_members_word_stands_whichever_tool_an_agent_tries() {
    let household = super::household().await;
    let side = side(&household, "ADA B").await;
    said_by_alice(&household, &side).await;
    let (server, write) = (&household.server, &household.write);
    let member = &household.member;

    let bills = format!("/api/v1/bills?item={}", side.item);
    let account = format!("/api/v1/accounts/{}", side.account);
    let (_, before) = api(server, write, Method::GET, &bills, None).await;
    let (_, account_before) = api(server, write, Method::GET, &account, None).await;
    // Each place of the name with its answer and who gave it, and every change so far.
    let (_, buyers_before) = api(server, write, Method::GET, "/api/v1/buyers", None).await;
    let mut places = buyers_before["items"].as_array().unwrap().iter();
    let place = places.find(|place| place["id"] == side.candidate).unwrap();
    assert_eq!(place["is"], json!({"member": member}));
    let audit = "/api/v1/audit?limit=200";
    let (status, audit_before) = api(server, write, Method::GET, audit, None).await;
    assert_eq!(status, StatusCode::OK);
    let revision = &before["plan_items"][0]["revision"];
    let answers = json!([{"due_on": DUE, "said": "paid_another_way"}]);
    for (name, arguments) in [
        (
            "answer_bills",
            json!({"item_id": side.item, "revision": revision, "answers": answers}),
        ),
        (
            "undo_bill_answer",
            json!({"item_id": side.item, "due_on": DUE}),
        ),
        (
            "set_buyer",
            json!({"candidate": side.candidate, "is": "not_a_member", "was": {"member": member}}),
        ),
        (
            "set_account_holders",
            json!({"account_id": side.account, "members": [],
                   "was": [{"from": null, "members": [member]}]}),
        ),
    ] {
        let Answer::Problem(refused) = tool(server, write, name, arguments).await else {
            panic!("{name} changed a member's word");
        };
        assert_eq!(refused["code"], "answered_by_member", "{name}");
    }
    let (_, after) = api(server, write, Method::GET, &bills, None).await;
    let (_, account_after) = api(server, write, Method::GET, &account, None).await;
    let (_, buyers_after) = api(server, write, Method::GET, "/api/v1/buyers", None).await;
    let (_, audit_after) = api(server, write, Method::GET, audit, None).await;
    assert_eq!(after, before);
    assert_eq!(account_after["holders"], account_before["holders"]);
    assert_eq!(buyers_after, buyers_before);
    let changes = |audit: &Value| audit["items"].as_array().unwrap().len();
    assert!(changes(&audit_before) < 200, "all of them are on the page");
    assert_eq!(changes(&audit_after), changes(&audit_before));
}

/// Sixty monthly bills, each paid this month by a payment of its own amount.
async fn sixty_bills(household: &Household) {
    let (server, write) = (&household.server, &household.write);
    let category = &household.category;
    for number in 0..60 {
        let amount = 20_000 + number * 100;
        let bill = json!({"name": format!("Bill number {number:02}"), "category": category,
                          "amount": {"minor_units": amount, "currency": "USD"},
                          "direction": "outflow",
                          "schedule": {"type": "recurring", "every": 1, "unit": "months",
                                       "anchor_on": "2026-01-05"}});
        made(household, "/api/v1/plan-items", bill).await;
        let paid = json!({"account": household.account, "posted_on": "2027-01-05",
                          "minor_units": -amount,
                          "description": format!("CARD PAYMENT BILLER {number:04}")});
        let paid = made(household, "/api/v1/transactions", paid).await;
        let filed = json!({"splits": [{"category": category, "minor_units": -amount}]});
        let uri = format!("/api/v1/transactions/{paid}");
        let (status, _) = api(server, write, Method::PATCH, &uri, Some(&filed)).await;
        assert_eq!(status, StatusCode::OK);
    }
}

#[tokio::test]
async fn a_page_of_a_household_with_60_bills_stays_small_and_says_what_it_leaves_out() {
    let household = super::household().await;
    sixty_bills(&household).await;
    let page = async |arguments: Value| {
        let (server, write) = (&household.server, &household.write);
        let Answer::Value(page) = tool(server, write, "list_bills", arguments).await else {
            panic!("the bills are listed");
        };
        page
    };
    let short = page(json!({})).await;
    let longest = page(json!({"limit": 200})).await;
    for (page, bills, most) in [
        (&short, 50, DEFAULT_PAGE_LIMIT),
        (&longest, 200, LONGEST_PAGE_LIMIT),
    ] {
        assert_eq!(page["items"].as_array().unwrap().len(), bills);
        let size = page.to_string().chars().count();
        assert!(size <= most, "a page of {bills}: {size}");
    }
    let mut listed = short["items"].as_array().unwrap().iter();
    assert!(listed.any(|bill| bill["state"] == "paid"));

    let full = page(json!({"view": "full"})).await;
    says_the_same(&short, &full);
}

/// Whether `value` says nothing: false, `null`, 0 or empty, an amount of 0 and a list cut short
/// with nothing in it included.
fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(is) => !is,
        Value::Number(number) => number.as_i64() == Some(0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(members) => members
            .iter()
            .all(|(name, member)| name == "currency" || is_nothing(member)),
    }
}

/// Holds one part of a compact page to the same part in full: what it has is the same, and what
/// it lacks is named in `left_out` and says nothing, but for `always`, which is never there.
fn lacks_nothing_unsaid(short: &Value, full: &Value, always: &[&str], left_out: &str) {
    let (short, full) = (short.as_object().unwrap(), full.as_object().unwrap());
    assert!(short.keys().all(|field| full.contains_key(field)));
    for (field, value) in full {
        if always.contains(&field.as_str()) {
            assert!(!short.contains_key(field), "{field}");
        } else if let Some(kept) = short.get(field) {
            if field != "payments" {
                assert_eq!(kept, value, "{field}");
            }
            continue;
        } else {
            assert!(is_nothing(value), "{field} is left out and says something");
        }
        assert!(left_out.contains(&format!("`{field}`")), "{field}");
    }
}

/// Holds the first page of a compact listing to the same page in full, each payment included.
fn says_the_same(short: &Value, full: &Value) {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let left_out = short["left_out"].as_str().unwrap();
    assert_eq!(short["next"], full["next"]);
    for (part, always) in [("items", &["category"][..]), ("plan_items", &[])] {
        let (short, full) = (list(&short[part]), list(&full[part]));
        assert_eq!(short.len(), full.len());
        for (short, full) in short.iter().zip(&full) {
            lacks_nothing_unsaid(short, full, always, left_out);
            let (short, full) = (list(&short["payments"]), list(&full["payments"]));
            assert_eq!(short.len(), full.len(), "payments");
            for (short, full) in short.iter().zip(&full) {
                let mut kept: Vec<_> = short.as_object().unwrap().keys().collect();
                kept.sort();
                let fields = [
                    "account",
                    "basis",
                    "minor_units",
                    "posted_on",
                    "transaction",
                ];
                assert_eq!(kept, fields);
                lacks_nothing_unsaid(short, full, &["linked_by", "closes"], left_out);
            }
        }
    }
    for summary in ["closed_by_agents", "items_by_agents"] {
        match short.get(summary) {
            Some(kept) => assert_eq!(kept, &full[summary], "{summary}"),
            None => assert!(is_nothing(&full[summary]), "{summary}"),
        }
    }
}

/// A bill paid in part, one that another payment may have paid, and one an agent closed: each is
/// in the compact view with its amounts, and only what says nothing is left out.
#[tokio::test]
async fn the_compact_view_keeps_a_part_paid_bill_and_a_payment_that_may_be_a_bills() {
    let household = super::household().await;
    let (server, write, category) = (&household.server, &household.write, &household.category);
    let mut payments = Vec::new();
    let mut items = Vec::new();
    for (name, planned, paid) in [("Part", 100_000, 40_000), ("Maybe", 9_000, 9_700)] {
        let bill = json!({"name": name, "category": category, "direction": "outflow",
                          "amount": {"minor_units": planned, "currency": "USD"},
                          "schedule": {"type": "recurring", "every": 1, "unit": "months",
                                       "anchor_on": "2027-01-05"}});
        items.push(made(&household, "/api/v1/plan-items", bill).await);
        let paid_on = json!({"account": household.account, "posted_on": "2027-01-05",
                             "minor_units": -paid, "description": format!("{name} BILLER")});
        let payment = made(&household, "/api/v1/transactions", paid_on).await;
        let filed = json!({"splits": [{"category": category, "minor_units": -paid}]});
        let uri = format!("/api/v1/transactions/{payment}");
        let (status, _) = api(server, write, Method::PATCH, &uri, Some(&filed)).await;
        assert_eq!(status, StatusCode::OK);
        payments.push(payment);
    }
    let closed = side(&household, "ADA B").await;
    let of_part = format!("/api/v1/bills?item={}", items[0]);
    let (_, part) = api(server, write, Method::GET, &of_part, None).await;
    for arguments in [
        json!({"item_id": items[0], "revision": part["plan_items"][0]["revision"],
               "paid_by": [{"due_on": "2027-01-05", "transaction": payments[0]}]}),
        json!({"item_id": closed.item, "revision": closed.revision,
               "answers": [{"due_on": DUE, "said": "paid_another_way"}]}),
    ] {
        let answer = tool(server, write, "answer_bills", arguments).await;
        assert!(matches!(answer, Answer::Value(_)));
    }

    let (_, full) = api(server, write, Method::GET, "/api/v1/bills", None).await;
    let compact = "/api/v1/bills?view=compact";
    let (_, short) = api(server, write, Method::GET, compact, None).await;
    says_the_same(&short, &full);
    let listed = short["items"].as_array().unwrap();
    let of = |item: &String| {
        let mut bills = listed.iter();
        let bill = bills.find(|bill| bill["item"] == json!(item) && bill["due_on"] == "2027-01-05");
        bill.unwrap()
    };
    let part = of(&items[0]);
    assert_eq!(part["paid"]["minor_units"], 40_000);
    assert_eq!(part["left"]["minor_units"], 60_000);
    assert_eq!(part["payments"][0]["transaction"], json!(payments[0]));
    assert_eq!(part["payments"][0]["minor_units"], 40_000);
    let mut candidates = of(&items[1])["may_be_paid_by"]["shown"]
        .as_array()
        .unwrap()
        .iter();
    let candidate = candidates.find(|one| one["transaction"] == json!(payments[1]));
    assert_ne!(candidate.unwrap()["left"]["minor_units"], 0);
    assert!(short.get("closed_by_agents").is_some());
}

/// `body` with the members of `more` beside its own.
fn with(mut body: Value, more: &[(&str, &Value)]) -> Value {
    for (name, value) in more {
        body[*name] = (*value).clone();
    }
    body
}

/// The bill and buyer tools' cases, an answer before it is taken back.
pub(super) async fn bill_cases(household: &Household) -> Vec<Case> {
    let by_tool = side(household, "ADA TOOL").await;
    let by_api = side(household, "ADA REST").await;
    let paid = json!({"answers": [{"due_on": DUE, "said": "paid_another_way"}],
                      "how_paid": {"autopay": true, "paid_from": {"other": "Green card, 4417"}}});
    let answers = |side: &Side| with(paid.clone(), &[("revision", &side.revision)]);
    let is = json!({"is": {"member": household.member}, "was": null});
    let buyer = |side: &Side| with(is.clone(), &[("candidate", &side.candidate)]);
    let held = json!({"members": [household.member], "from": "2026-10-01", "was": []});
    vec![
        get("list_bills", json!({}), "/api/v1/bills?view=compact"),
        get("list_bills", json!({"view": "full"}), "/api/v1/bills"),
        get(
            "list_bills",
            json!({"state": "open", "item": household.item, "from": "2026-10-01", "limit": 1}),
            &format!(
                "/api/v1/bills?state=open&item={}&from=2026-10-01&limit=1&view=compact",
                household.item
            ),
        ),
        get(
            "list_bills",
            json!({"paid_from": household.account}),
            &format!("/api/v1/bills?paid_from={}&view=compact", household.account),
        ),
        Case {
            tool: "answer_bills",
            arguments: with(answers(&by_tool), &[("item_id", &json!(by_tool.item))]),
            method: Method::PUT,
            uri: format!("/api/v1/plan-items/{}/bills", by_api.item),
            body: Some(answers(&by_api)),
        },
        Case {
            tool: "undo_bill_answer",
            arguments: json!({"item_id": by_tool.item, "due_on": DUE}),
            method: Method::DELETE,
            uri: format!("/api/v1/plan-items/{}/bills/{DUE}", by_api.item),
            body: None,
        },
        Case {
            tool: "set_buyer",
            arguments: buyer(&by_tool),
            method: Method::PUT,
            uri: "/api/v1/buyers".to_owned(),
            body: Some(buyer(&by_api)),
        },
        get("list_buyers", json!({}), "/api/v1/buyers"),
        get(
            "list_buyers",
            json!({"by": "agents"}),
            "/api/v1/buyers?by=agents",
        ),
        get(
            "list_buyers",
            json!({"unlinked": true, "limit": 1, "after": by_tool.candidate}),
            &format!(
                "/api/v1/buyers?unlinked=true&limit=1&after={}",
                by_tool.candidate.as_str().unwrap()
            ),
        ),
        Case {
            tool: "set_account_holders",
            arguments: with(held.clone(), &[("account_id", &json!(by_tool.account))]),
            method: Method::PUT,
            uri: format!("/api/v1/accounts/{}/holders", by_api.account),
            body: Some(held),
        },
    ]
}
