//! What a client generated from the document reads and sends is what the server means: each
//! alternative of a union has a name and a tag, and `null` does what `x-null-clears` says.

use std::collections::{BTreeMap, BTreeSet};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use coffer_domain::buyers::BuyerIs;
use coffer_domain::forecast::{Blocker, Caution, LineSource, LookEntry};
use coffer_domain::future::{FutureBlocker, FutureCaution};
use coffer_domain::identity::{Actor, Role, Scope, TokenName, Via};
use coffer_domain::ids::{AccountId, PlannedItemId};
use coffer_domain::money::Currency;
use coffer_domain::net_worth::{NetWorthBlocker, NetWorthCaution, NetWorthChangeCaution};
use coffer_domain::plan::{CoverSource, EmergencyFundTarget, PlanSchedule};
use coffer_domain::spending_comparison::ComparisonCaution;
use coffer_domain::transfer_rate::RateCheck;
use coffer_server::http::router;
use coffer_server::testkit::TestServer;
use http_body_util::BodyExt as _;
use secrecy::ExposeSecret as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::document_json;

const COMPONENTS: &str = "#/components/schemas/";

/// The unions no field tells apart, and why.
const WITHOUT_A_TAG: [(&str, &str); 4] = [
    (
        "AuditValue",
        "a plain value: null, a flag, a number or text",
    ),
    ("BuyerIs", "a word, or an object with its one field"),
    ("PaidFromInput", "the one field it has says which it is"),
    ("PaidFromView", "the one field it has says which it is"),
];

/// Every union below `node`: where it is, and its alternatives but `null`. A field that may be
/// `null` isn't one.
fn unions<'a>(at: &str, node: &'a Value, found: &mut Vec<(String, Vec<&'a Value>)>) {
    match node {
        Value::Object(object) => {
            for (key, value) in object {
                if matches!(key.as_str(), "oneOf" | "anyOf") {
                    let alternatives = value.as_array().unwrap().iter();
                    let others: Vec<_> = alternatives.filter(|one| one["type"] != "null").collect();
                    if others.len() > 1 {
                        found.push((at.to_owned(), others));
                    }
                }
                unions(&format!("{at}/{key}"), value, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                unions(at, item, found);
            }
        }
        _ => {}
    }
}

fn component<'a>(document: &'a Value, reference: &Value) -> Option<&'a Value> {
    let name = reference["$ref"].as_str()?.strip_prefix(COMPONENTS)?;
    document["components"]["schemas"].get(name)
}

/// The fields `schema` always has with one fixed value, its `allOf` parts included.
fn tags(schema: &Value) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for part in schema["allOf"].as_array().into_iter().flatten() {
        found.extend(tags(part));
    }
    for name in schema["required"].as_array().into_iter().flatten() {
        let name = name.as_str().unwrap();
        if let Some([Value::String(only)]) = schema["properties"][name]["enum"]
            .as_array()
            .map(Vec::as_slice)
        {
            found.insert(name.to_owned(), only.clone());
        }
    }
    found
}

/// What is wrong with a union for a generated client.
fn wrong_with(document: &Value, at: &str, alternatives: &[&Value]) -> Option<String> {
    let Some(name) = at.strip_prefix("/components/schemas/") else {
        return Some("has no name of its own".to_owned());
    };
    let untagged = WITHOUT_A_TAG.iter().any(|(union, _)| *union == name);
    if name == "AuditValue" {
        return None;
    }
    let named: Option<Vec<_>> = alternatives
        .iter()
        .map(|one| component(document, one))
        .collect();
    let Some(named) = named else {
        return Some("has an alternative without a name".to_owned());
    };
    let tags: Vec<_> = named.into_iter().map(tags).collect();
    let tag = tags[0].keys().find(|field| {
        let values: BTreeSet<_> = tags.iter().filter_map(|tags| tags.get(*field)).collect();
        values.len() == tags.len()
    });
    match (tag, untagged) {
        (None, false) => return Some("has no tag".to_owned()),
        (Some(_), true) => return Some("has a tag after all".to_owned()),
        _ => {}
    }
    let discriminator = &document["components"]["schemas"][name]["discriminator"];
    if discriminator.is_null() {
        return None;
    }
    let mapping: serde_json::Map<_, _> = tags
        .iter()
        .zip(alternatives)
        .map(|(tags, one)| (tags[tag.unwrap()].clone(), one["$ref"].clone()))
        .collect();
    (*discriminator != json!({"propertyName": tag, "mapping": mapping}))
        .then(|| "has a discriminator that leads elsewhere".to_owned())
}

#[test]
fn every_union_and_its_alternatives_have_a_name_and_a_tag() {
    let document = document_json();
    let mut found = Vec::new();
    unions("", &document, &mut found);
    let wrong: Vec<_> = found
        .iter()
        .filter_map(|(at, alternatives)| {
            Some(format!("{at} {}", wrong_with(&document, at, alternatives)?))
        })
        .collect();
    assert_eq!(wrong, Vec::<String>::new());
    for (name, _) in WITHOUT_A_TAG {
        let at = format!("/components/schemas/{name}");
        assert!(
            found.iter().any(|(union, _)| *union == at),
            "{name} is gone"
        );
    }
}

/// A union and one of its values: what is sent, the alternative's name and the exact JSON.
type Sample = (&'static str, Value, &'static str, Value);

fn wire(value: &dyn erased::Json) -> Value {
    value.json()
}

/// The unions of the plan, its forecast and what needs a look.
#[test]
fn a_union_of_the_plan_is_sent_as_before_and_as_its_named_alternative_says() {
    let item = PlannedItemId::new();
    let usd = Currency::parse("USD").unwrap();
    let on = "2026-11-05".parse().unwrap();
    assert_sent_as_named([
        (
            "Blocker",
            wire(&Blocker::NoCountedAccounts),
            "NoCountedAccounts",
            json!({"kind": "no_counted_accounts"}),
        ),
        (
            "Caution",
            wire(&Caution::EmergencyFundNotSet { currency: usd }),
            "EmergencyFundNotSet",
            json!({"kind": "emergency_fund_not_set", "currency": "USD"}),
        ),
        (
            "Caution",
            wire(&Caution::GoalLinkedBothSides {
                goal: LineSource::PlannedItem { id: item },
            }),
            "GoalLinkedBothSides",
            json!({"kind": "goal_linked_both_sides",
                "goal": {"kind": "planned_item", "id": item}}),
        ),
        (
            "LineSource",
            wire(&LineSource::Hypothetical { index: 2 }),
            "Hypothetical",
            json!({"kind": "hypothetical", "index": 2}),
        ),
        (
            "CoverSource",
            wire(&CoverSource::Bucket(item)),
            "Bucket",
            json!({"kind": "bucket", "item": item}),
        ),
        (
            "CoverSource",
            wire(&CoverSource::EmergencyFund),
            "EmergencyFund",
            json!({"kind": "emergency_fund"}),
        ),
        (
            "EmergencyFundTarget",
            wire(&EmergencyFundTarget::MonthsOfOutflows { months: 3 }),
            "MonthsOfOutflows",
            json!({"kind": "months_of_outflows", "months": 3}),
        ),
        (
            "PlanSchedule",
            wire(&PlanSchedule::OneOff { on }),
            "OneOff",
            json!({"type": "one_off", "on": "2026-11-05"}),
        ),
        (
            "LookEntry",
            wire(&LookEntry::TransactionsToCheck { count: 4 }),
            "TransactionsToCheck",
            json!({"kind": "transactions_to_check", "count": 4}),
        ),
    ]);
}

/// The unions of net worth, the future, the spending reports, transfers and buyers.
#[test]
fn a_union_of_the_reports_is_sent_as_before_and_as_its_named_alternative_says() {
    let account = AccountId::new();
    let on = "2026-11-05".parse().unwrap();
    assert_sent_as_named([
        (
            "FutureBlocker",
            wire(&FutureBlocker::NoDisplayCurrency),
            "NoDisplayCurrency",
            json!({"kind": "no_display_currency"}),
        ),
        (
            "FutureCaution",
            wire(&FutureCaution::NetWorthProvisional),
            "NetWorthProvisional",
            json!({"kind": "net_worth_provisional"}),
        ),
        (
            "NetWorthBlocker",
            wire(&NetWorthBlocker::Rebuilding),
            "Rebuilding",
            json!({"kind": "rebuilding"}),
        ),
        (
            "NetWorthCaution",
            wire(&NetWorthCaution::BalanceMissing { account }),
            "BalanceMissing",
            json!({"kind": "balance_missing", "account": account}),
        ),
        (
            "NetWorthChangeCaution",
            wire(&NetWorthChangeCaution::PossibleDuplicate { account }),
            "PossibleDuplicate",
            json!({"kind": "possible_duplicate", "account": account}),
        ),
        (
            "ComparisonCaution",
            wire(&ComparisonCaution::AccountHistoryStartsLater {
                account,
                first_on: on,
            }),
            "AccountHistoryStartsLater",
            json!({"kind": "account_history_starts_later", "account": account,
                "first_on": "2026-11-05"}),
        ),
        (
            "RateCheck",
            wire(&RateCheck::Agrees { rate_on: on }),
            "Agrees",
            json!({"status": "agrees", "rate_on": "2026-11-05"}),
        ),
        (
            "BuyerIs",
            wire(&BuyerIs::NotAMember),
            "NotAMember",
            json!("not_a_member"),
        ),
    ]);
}

/// What is sent, as clients of the last release read it, is what the document has for the
/// alternative it names.
fn assert_sent_as_named(samples: impl IntoIterator<Item = Sample>) {
    let document = document_json();
    for (union, sent, alternative, expected) in samples {
        assert_eq!(sent, expected, "{union}{alternative}");
        let name = format!("{union}{alternative}");
        let reference = json!({"$ref": format!("{COMPONENTS}{name}")});
        let listed = document["components"]["schemas"][union]["oneOf"]
            .as_array()
            .unwrap();
        assert!(listed.contains(&reference), "{name} isn't an alternative");
        let schema = component(&document, &reference).unwrap();
        let Some(sent) = sent.as_object() else {
            assert_eq!(schema["enum"], json!([sent]), "{name}");
            continue;
        };
        for (field, value) in tags(schema) {
            assert_eq!(sent[&field], value, "{name}");
        }
        let fields: BTreeSet<_> = sent.keys().collect();
        let documented: BTreeSet<_> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(fields, documented, "{name}");
    }
}

mod erased {
    use serde::Serialize;
    use serde_json::Value;

    pub trait Json {
        fn json(&self) -> Value;
    }

    impl<T: Serialize> Json for T {
        fn json(&self) -> Value {
            serde_json::to_value(self).unwrap()
        }
    }
}

/// Whether a field's schema takes `null`.
fn takes_null(schema: &Value) -> bool {
    schema["type"]
        .as_array()
        .is_some_and(|types| types.contains(&json!("null")))
        || schema["oneOf"]
            .as_array()
            .is_some_and(|parts| parts.contains(&json!({"type": "null"})))
}

/// The optional fields of `operation`'s body that take `null`, by their path in it.
pub(super) fn nullable(document: &Value, operation: &Value) -> BTreeSet<String> {
    fn walk(document: &Value, at: &str, schema: &Value, found: &mut BTreeSet<String>) {
        let schema = component(document, schema).unwrap_or(schema);
        walk_items(document, at, schema, found);
        for (name, field) in schema["properties"].as_object().into_iter().flatten() {
            let at = format!("{at}{name}");
            let required = schema["required"].as_array();
            if takes_null(field) && !required.is_some_and(|names| names.contains(&json!(name))) {
                found.insert(at.clone());
            }
            let inner = field["oneOf"].as_array().into_iter().flatten();
            for schema in inner.chain([field]) {
                walk_items(document, &at, schema, found);
                if component(document, schema).is_some_and(|one| one["type"] == "object") {
                    walk(document, &format!("{at}."), schema, found);
                }
            }
        }
    }
    fn walk_items(document: &Value, at: &str, schema: &Value, found: &mut BTreeSet<String>) {
        if schema["items"].is_object() {
            walk(document, &format!("{at}[]."), &schema["items"], found);
        }
    }
    let mut found = BTreeSet::new();
    let body = &operation["requestBody"]["content"]["application/json"]["schema"];
    walk(document, "", body, &mut found);
    found
}

pub(super) fn clears(operation: &Value) -> Option<BTreeSet<String>> {
    let fields = operation["x-null-clears"].as_array()?.iter();
    Some(fields.map(|one| one.as_str().unwrap().to_owned()).collect())
}

pub(super) fn operation<'a>(document: &'a Value, id: &str) -> &'a Value {
    let paths = document["paths"].as_object().unwrap().values();
    paths
        .flat_map(|path| path.as_object().unwrap().values())
        .find(|operation| operation["operationId"] == id)
        .unwrap()
}

/// A new change that takes `null` has to say what that does, for fields that are there.
#[test]
fn every_change_says_what_null_does() {
    let document = document_json();
    let mut silent = Vec::new();
    for (_, path) in document["paths"].as_object().unwrap() {
        for (method, operation) in path.as_object().unwrap() {
            let id = operation["operationId"].as_str().unwrap();
            let fields = nullable(&document, operation);
            match clears(operation) {
                Some(cleared) => assert!(cleared.is_subset(&fields), "{id}: {cleared:?}"),
                None if matches!(method.as_str(), "patch" | "put") && !fields.is_empty() => {
                    silent.push(id);
                }
                None => {}
            }
        }
    }
    assert_eq!(silent, Vec::<&str>::new());
    let of_one = clears(operation(&document, "updateTransaction")).unwrap();
    let of_many = of_one
        .iter()
        .map(|field| format!("operations[].patch.{field}"));
    let batch = operation(&document, "batchUpdateTransactions");
    assert_eq!(clears(batch).unwrap(), of_many.collect());
}

pub(super) struct World {
    server: TestServer,
    token: String,
    pub(super) member: Value,
}

impl World {
    pub(super) async fn new() -> Self {
        let server = TestServer::new().await;
        let link = server.identity.bootstrap_link().await.unwrap().unwrap();
        let member = server.authenticator().enroll(&link, "alice", "Alice").await;
        let alice = Actor {
            member,
            role: Role::Admin,
            via: Via::Session(coffer_server::testkit::session_of(member)),
        };
        let token = coffer_server::auth::NewToken {
            name: TokenName::parse("claude").unwrap(),
            scope: Scope::Admin,
            lifetime: None,
            grants: Vec::new(),
            areas: coffer_server::testkit::unlimited_areas(Scope::Admin),
        };
        let check = coffer_server::auth::Check::AssumedForTests;
        let (_, secret) = server
            .agent_tokens
            .create(&alice, check, token)
            .await
            .unwrap();
        Self {
            token: secret.expose_secret().to_owned(),
            member: json!(member),
            server,
        }
    }

    async fn ask(&self, method: Method, uri: &str, body: Option<&Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1/{uri}"))
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let answer = router(self.server.app_state())
            .oneshot(request)
            .await
            .unwrap();
        let status = answer.status();
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// The answer to what has to succeed.
    pub(super) async fn done(&self, method: Method, uri: &str, body: Option<Value>) -> Value {
        let (status, answer) = self.ask(method, uri, body.as_ref()).await;
        assert!(status.is_success(), "{uri} {body:?}: {answer}");
        answer
    }

    pub(super) async fn made(&self, uri: &str, body: Value) -> String {
        let made = self.done(Method::POST, uri, Some(body)).await;
        made["id"].as_str().unwrap().to_owned()
    }
}

/// An operation, where it is, where what it changed is read, and a value for each field.
pub(super) struct Change {
    operation: &'static str,
    method: Method,
    pub(super) uri: String,
    pub(super) read: String,
    pub(super) set: Value,
}

/// Fields that say how to change rather than what: they are kept nowhere.
const KEPT_NOWHERE: [&str; 2] = ["expected_revision", "effective_from"];

fn patch(operation: &'static str, uri: String, set: Value) -> Change {
    Change {
        operation,
        method: Method::PATCH,
        read: uri.clone(),
        uri,
        set,
    }
}

fn usd(minor: i64) -> Value {
    json!({"minor_units": minor, "currency": "USD"})
}

/// Every change operation but that of bills, after the things they change.
pub(super) async fn changes(world: &World) -> Vec<Change> {
    let account = json!({"name": "Checking", "kind": "checking", "currency": "USD"});
    let hint = world.made("accounts", account.clone()).await;
    let changed = world.made("accounts", account).await;
    let group = world.made("category-groups", json!({"name": "Home"})).await;
    let food = json!({"group": group, "name": "Food", "kind": "expense"});
    let category = world.made("categories", food).await;
    let mut all = of_accounts_and_categories(world, changed, &group).await;
    all.extend(of_the_household());
    all.extend(of_what_is_spent(world, &hint, &category).await);
    all
}

/// What names an account or a category.
async fn of_accounts_and_categories(world: &World, account: String, group: &str) -> Vec<Change> {
    let other = world.made("category-groups", json!({"name": "Away"})).await;
    let trips = json!({"group": group, "name": "Trips", "kind": "expense"});
    let moved = world.made("categories", trips).await;
    let categories = |change| Change {
        read: "categories".to_owned(),
        ..change
    };
    vec![
        patch(
            "updateAccount",
            format!("accounts/{account}"),
            json!({
                "name": "Held", "kind": "savings", "liquidity": "invested",
                "include_in_net_worth": false, "include_in_forecast": false, "closed": true,
                "belongs_to": "someone_else", "beneficiary": "Sam",
            }),
        ),
        categories(patch(
            "updateCategoryGroup",
            format!("category-groups/{other}"),
            json!({
                "name": "Far", "position": 7, "archived": true,
            }),
        )),
        categories(patch(
            "updateCategory",
            format!("categories/{moved}"),
            json!({
                "name": "Travel", "kind": "expense", "group": group, "position": 7, "archived": true,
                "set_apart": true,
            }),
        )),
    ]
}

/// The household's settings, one of them for each currency.
fn of_the_household() -> Vec<Change> {
    vec![
        patch(
            "updateHouseholdSettings",
            "household/settings".to_owned(),
            json!({
                "include_income": true, "default_horizon_months": 9, "stale_after_days": 9,
                "display_currency": "USD", "timezone": "America/Los_Angeles",
            }),
        ),
        Change {
            method: Method::PUT,
            read: "household/thresholds".to_owned(),
            ..patch(
                "setCurrencyThresholds",
                "household/thresholds/USD".to_owned(),
                json!({"auto_cover": 5}),
            )
        },
        Change {
            read: "future".to_owned(),
            ..patch(
                "updateFutureSettings",
                "future/settings".to_owned(),
                json!({
                    "target": usd(9_000_000), "growth_bp": 300, "monthly_saving": usd(700),
                    "include_house": true,
                }),
            )
        },
    ]
}

/// A purchase, and the rule and the planned item that say what it is.
async fn of_what_is_spent(world: &World, hint: &str, category: &str) -> Vec<Change> {
    let rule = json!({"match_kind": "contains", "pattern": "SHOP", "category": category});
    let rule = world.made("rules", rule).await;
    let schedule = json!({"type": "recurring", "every": 1, "unit": "months",
                          "anchor_on": "2026-01-28"});
    let item = json!({"name": "Rent", "category": category, "amount": usd(1_000),
                      "direction": "outflow", "schedule": schedule});
    let item = world.made("plan-items", item).await;
    let bought = json!({"account": hint, "posted_on": "2026-10-01", "minor_units": -500,
                        "description": "SHOP"});
    let bought = world.made("transactions", bought).await;
    let read = world
        .done(Method::GET, &format!("transactions/{bought}"), None)
        .await;
    let orders = json!({"orders": ["amazon.com:112-1234567-1234567"],
                        "expected_revision": read["revision"]});
    world
        .done(
            Method::PATCH,
            &format!("transactions/{bought}"),
            Some(orders),
        )
        .await;
    vec![
        patch(
            "updateRule",
            format!("rules/{rule}"),
            json!({
                "match_kind": "starts_with", "pattern": "MARKET", "account": hint, "category": category,
                "amount": {"currency": "USD", "min_minor": -900, "max_minor": -100},
                "assignee": world.member, "position": 3, "enabled": false,
            }),
        ),
        patch(
            "updatePlanItem",
            format!("plan-items/{item}"),
            json!({
                "name": "Lease", "category": category, "amount": usd(2_000), "direction": "outflow",
                "account_hint": hint, "notes": "Since May", "active": false, "schedule": schedule,
                "spending": "bill", "tier": "essentials",
            }),
        ),
        patch(
            "updateTransaction",
            format!("transactions/{bought}"),
            json!({
                "payee": "Market", "notes": "For Sam", "review": "reviewed", "assignee": world.member,
                "splits": [{"category": category, "minor_units": -500}],
            }),
        ),
    ]
}

/// Each field is set, then sent as `null` alone: what is read after says whether that cleared
/// it. An app that leaves out what `null` ignores, or the reverse, would lose what a person
/// wrote or fail to remove it.
#[tokio::test]
async fn null_clears_what_the_document_says_and_nothing_else() {
    let document = document_json();
    let world = World::new().await;
    let mut wrong = Vec::new();
    for change in changes(&world).await {
        let Change {
            operation: id,
            method,
            uri,
            read,
            set,
        } = change;
        let operation = operation(&document, id);
        let marked = clears(operation).unwrap();
        for field in nullable(&document, operation) {
            if field.contains(['.', '[']) {
                continue;
            }
            let kept = !KEPT_NOWHERE.contains(&field.as_str()) && field != "orders";
            assert!(
                !kept || !set[&field].is_null(),
                "{id}: no value for {field}"
            );
            world.done(method.clone(), &uri, Some(set.clone())).await;
            let before = world.done(Method::GET, &read, None).await;
            world
                .done(method.clone(), &uri, Some(json!({(field.as_str()): null})))
                .await;
            let after = world.done(Method::GET, &read, None).await;
            if (before != after) != marked.contains(&field) {
                wrong.push(format!("{id}.{field}"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// The same for what is said of an item's bills, each word with the revision it needs.
#[tokio::test]
async fn null_takes_back_what_was_said_of_bills() {
    let document = document_json();
    let world = World::new().await;
    let item = changes(&world).await;
    let item = item
        .iter()
        .find(|one| one.operation == "updatePlanItem")
        .unwrap();
    let id = item.uri.rsplit('/').next().unwrap();
    let listed = format!("bills?item={id}&view=full");
    let said = async |field: &str, value: Value| {
        let read = world.done(Method::GET, &listed, None).await;
        let mut body = match field.split_once('.') {
            Some((outer, inner)) => json!({(outer): {(inner): value}}),
            None => json!({(field): value}),
        };
        body["revision"] = read["plan_items"][0]["revision"].clone();
        world
            .done(Method::PUT, &format!("{}/bills", item.uri), Some(body))
            .await;
        let mut now = world.done(Method::GET, &listed, None).await["plan_items"][0].take();
        now["revision"].take();
        now
    };
    let values = [
        ("ended_on", json!("2027-01-10")),
        ("how_paid.autopay", json!(true)),
        ("how_paid.paid_from", json!({"other": "Green card"})),
        ("paid_outside_from", json!("2027-01-10")),
    ];
    let marked = clears(operation(&document, "answerBills")).unwrap();
    assert_eq!(
        marked,
        values
            .iter()
            .map(|(field, _)| (*field).to_owned())
            .collect()
    );
    for (field, value) in values {
        let then = said(field, value).await;
        assert_ne!(then, said(field, Value::Null).await, "{field}");
    }
}

/// A client tells the views apart by a field that each always has.
#[tokio::test]
async fn an_answer_says_which_view_it_is() {
    let world = World::new().await;
    let bought = changes(&world).await.pop().unwrap();
    let id = bought.uri.rsplit('/').next().unwrap();
    let batch = json!({"operations": [{"id": id, "patch": {"notes": "Again"}}]});
    for view in ["full", "compact"] {
        for (method, uri, body) in [
            (Method::GET, "transactions", None),
            (Method::GET, "bills", None),
            (Method::POST, "transactions/batch", Some(batch.clone())),
        ] {
            let answer = world
                .done(method, &format!("{uri}?view={view}"), body)
                .await;
            assert_eq!(answer["view"], view, "{uri}");
            assert!(answer["items"].is_array(), "{uri}");
        }
        let unasked = world.done(Method::GET, "transactions", None).await;
        assert_eq!(unasked["view"], "full");
    }
}

/// An app moves the decimal point by these.
#[tokio::test]
async fn every_currency_is_served_with_its_decimals() {
    let world = World::new().await;
    let answer = world.done(Method::GET, "currencies", None).await;
    let served: BTreeMap<_, _> = answer["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| {
            (
                one["currency"].as_str().unwrap(),
                one["decimals"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(served.len(), Currency::all().count());
    for (code, decimals) in [("USD", 2), ("JPY", 0), ("KWD", 3), ("ISK", 0), ("HUF", 2)] {
        assert_eq!(served[code], decimals, "{code}");
    }
}
