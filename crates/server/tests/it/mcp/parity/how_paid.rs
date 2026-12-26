//! How a bill is paid, over MCP (autopay design §11, 13): an agent says it with `answer_bills` and
//! reads it with `list_bills`, each time what the API says, and "nobody said" is never "no".

use axum::http::{Method, StatusCode};
use coffer_domain::identity::{Actor, Role, Via};
use coffer_domain::ids::MemberId;
use serde_json::{Value, json};

use super::{Answer, Household, api, id, tool};

/// Today is in January 2027.
const THIS_MONTH: &str = "2027-01-01";
const NEXT_MONTH: &str = "2027-02-01";
const OUTSIDE: &str = "Green card, 4417";

async fn bill(household: &Household, name: &str) -> String {
    let body = json!({"name": name, "category": household.category, "direction": "outflow",
                      "amount": {"minor_units": 3_000, "currency": "USD"},
                      "schedule": {"type": "recurring", "every": 1, "unit": "months",
                                   "anchor_on": "2027-01-20"}});
    let (server, write) = (&household.server, &household.write);
    let made = api(
        server,
        write,
        Method::POST,
        "/api/v1/plan-items",
        Some(&body),
    );
    let (status, made) = made.await;
    assert_eq!(status, StatusCode::CREATED);
    id(&made)
}

/// What `list_bills` answers in each view, which is what the API answers.
async fn listed(household: &Household, name: &str, value: &str) -> (Value, Value) {
    let (server, write) = (&household.server, &household.write);
    let mut views = Vec::new();
    for view in ["compact", "full"] {
        let arguments = Value::from_iter([(name, value), ("view", view)]);
        let Answer::Value(by_tool) = tool(server, write, "list_bills", arguments).await else {
            panic!("the bills are listed");
        };
        let uri = format!("/api/v1/bills?{name}={value}&view={view}");
        let (status, by_api) = api(server, write, Method::GET, &uri, None).await;
        assert_eq!((status, &by_tool), (StatusCode::OK, &by_api), "{view}");
        views.push(by_tool);
    }
    let full = views.pop().unwrap();
    (views.pop().unwrap(), full)
}

/// What `answer_bills` answers to `how_paid`, decided on `revision` or else what the item is now.
async fn says(
    household: &Household,
    item: &str,
    how_paid: Value,
    revision: Option<&Value>,
) -> Answer {
    let now = listed(household, "item", item).await.0["plan_items"][0]["revision"].clone();
    let arguments = json!({"item_id": item, "revision": revision.unwrap_or(&now),
                           "how_paid": how_paid});
    let (server, write) = (&household.server, &household.write);
    tool(server, write, "answer_bills", arguments).await
}

fn refused(answer: Answer, code: &str) -> String {
    let Answer::Problem(problem) = answer else {
        panic!("it is refused");
    };
    assert_eq!(problem["code"], code);
    problem["detail"].as_str().unwrap().to_owned()
}

/// The bill of `month` in a page.
fn bill_of<'a>(page: &'a Value, month: &str) -> &'a Value {
    let mut bills = page["items"].as_array().unwrap().iter();
    let bill = bills.find(|bill| bill["due_on"].as_str().unwrap().starts_with(month));
    bill.unwrap()
}

/// The compact view leaves out what nobody said and keeps a `false`, a word that waits and one that
/// says it isn't known, and says what a missing fact means.
#[tokio::test]
async fn never_said_not_known_no_and_a_waiting_word_are_told_apart() {
    let household = super::household().await;
    let item = bill(&household, "Phone").await;
    let (short, full) = listed(&household, "item", &item).await;
    assert_eq!(bill_of(&short, "2027-01").get("autopay"), None);
    assert_eq!(bill_of(&short, "2027-01").get("paid_from"), None);
    assert_eq!(bill_of(&full, "2027-01")["autopay"], Value::Null);
    assert_eq!(short["plan_items"][0].get("how_paid"), None);
    let left_out = short["left_out"].as_str().unwrap();
    for fact in ["`autopay`", "`paid_from`"] {
        assert!(left_out.contains(fact), "{fact}");
    }

    let account = json!({"account": household.account});
    let now = json!({"autopay": false, "paid_from": account, "from": THIS_MONTH});
    let later = json!({"paid_from": {"other": OUTSIDE}, "from": NEXT_MONTH});
    for how_paid in [now, later] {
        let answer = says(&household, &item, how_paid, None).await;
        assert!(matches!(answer, Answer::Value(_)));
    }

    let (short, _) = listed(&household, "item", &item).await;
    let (january, february) = (bill_of(&short, "2027-01"), bill_of(&short, "2027-02"));
    assert_eq!(january["autopay"], false, "a no is said, not left out");
    let account = &january["paid_from"]["account"];
    assert_eq!(account["id"], json!(household.account));
    assert_eq!(february["autopay"], false);
    assert_eq!(february["paid_from"], json!({"other": OUTSIDE}));
    let words = &short["plan_items"][0]["how_paid"]["paid_from"];
    assert_eq!(words["now"]["from"], THIS_MONTH);
    assert_eq!(words["waiting"][0]["from"], NEXT_MONTH);

    let unknown = json!({"autopay": null, "from": NEXT_MONTH});
    let answer = says(&household, &item, unknown, None).await;
    assert!(matches!(answer, Answer::Value(_)));
    let (short, _) = listed(&household, "item", &item).await;
    assert_eq!(bill_of(&short, "2027-01")["autopay"], false);
    assert_eq!(bill_of(&short, "2027-02").get("autopay"), None);
    let waiting = &short["plan_items"][0]["how_paid"]["autopay"]["waiting"];
    assert_eq!(waiting[0]["value"], Value::Null);
}

/// `paid_from` finds what an account pays now or will, and nothing else.
#[tokio::test]
async fn the_filter_finds_what_an_account_pays() {
    let household = super::household().await;
    let phone = bill(&household, "Phone").await;
    bill(&household, "Internet").await;
    let (none, _) = listed(&household, "paid_from", &household.account).await;
    assert_eq!(none["items"], json!([]));
    let how_paid = json!({"paid_from": {"account": household.account}, "from": NEXT_MONTH});
    let answer = says(&household, &phone, how_paid, None).await;
    assert!(matches!(answer, Answer::Value(_)));

    let (found, _) = listed(&household, "paid_from", &household.account).await;

    let items = found["plan_items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["item"], json!(phone));
}

/// An agent that decided on an older read is told to read again, and a member's word stands. Neither
/// writes anything.
#[tokio::test]
async fn a_stale_revision_and_a_members_word_are_refused() {
    let household = super::household().await;
    let item = bill(&household, "Phone").await;
    let old = listed(&household, "item", &item).await.0["plan_items"][0]["revision"].clone();
    let member: MemberId = household.member.parse().unwrap();
    let alice = Actor {
        member,
        role: Role::Admin,
        via: Via::Session(coffer_server::testkit::session_of(member)),
    };
    let said = serde_json::from_value(json!({"how_paid": {"autopay": false}})).unwrap();
    let ledger = &household.server.ledger;
    let of = item.parse().unwrap();
    ledger.answer_bills(&alice, of, &said).await.unwrap();
    let before = listed(&household, "item", &item).await;

    let on_autopay = json!({"autopay": true});
    let stale = says(&household, &item, on_autopay.clone(), Some(&old)).await;
    refused(stale, "conflict");
    let hers = says(&household, &item, on_autopay, None).await;
    let detail = refused(hers, "answered_by_member");

    assert!(detail.contains("`autopay`"), "it names the fact");
    assert!(detail.contains(THIS_MONTH), "and the day");
    assert_eq!(listed(&household, "item", &item).await, before);
}
