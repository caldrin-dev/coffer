//! The words a model works from: how long each tool's description is, and that the calls
//! `docs/agent-usage.md` shows for the writing tools go through as they are written.

use std::collections::{BTreeMap, BTreeSet};

use axum::http::Method;
use serde_json::{Value, json};

use super::super::{Answer, tool};
use super::covers::cover_cases;
use super::pairs::{pair_cases, revision};
use super::{api, household, listed_tools};

const GUIDE: &str = include_str!("../../../../../../docs/agent-usage.md");

/// What clients cut a description at, some without a word.
const LONGEST: usize = 2_048;
/// All of them together are read by a model before it does anything.
const ALL_TOGETHER: usize = 37_000;

#[tokio::test]
async fn no_description_is_cut_and_all_of_them_stay_short() {
    let household = household().await;
    let mut all = 0;
    for tool in listed_tools(&household.server, &household.admin).await {
        let length = tool["description"].as_str().unwrap().chars().count();
        assert!(length < LONGEST, "{}: {length}", tool["name"]);
        all += length;
    }
    assert!(all < ALL_TOGETHER, "all together: {all}");
}

/// The tool calls in the guide's JSON examples, in order.
fn examples() -> Vec<(String, Value)> {
    let calls = GUIDE
        .split("```json\n")
        .skip(1)
        .filter_map(|rest| serde_json::from_str::<Value>(rest.split("```").next()?).ok())
        .filter_map(|example| match example {
            Value::Array(calls) => Some(calls),
            _ => None,
        })
        .flatten();
    calls
        .filter_map(|call| {
            let name = call["name"].as_str()?.to_owned();
            Some((name, call.get("arguments")?.clone()))
        })
        .collect()
}

/// `value` with each `<placeholder>` in it filled in.
fn filled(value: Value, ids: &BTreeMap<&str, Value>) -> Value {
    match value {
        Value::String(text) if text.starts_with('<') => ids
            .get(text.as_str())
            .unwrap_or_else(|| panic!("no value for {text}"))
            .clone(),
        Value::Array(items) => items.into_iter().map(|item| filled(item, ids)).collect(),
        Value::Object(members) => members
            .into_iter()
            .map(|(name, member)| (name, filled(member, ids)))
            .collect(),
        other => other,
    }
}

#[tokio::test]
async fn the_guide_shows_a_call_that_works_for_every_writing_tool() {
    let household = household().await;
    let covers = cover_cases(&household).await;
    let arguments = |name: &str| {
        let mut cases = covers.iter();
        cases
            .find(|case| case.tool == name)
            .unwrap()
            .arguments
            .clone()
    };
    let cover = arguments("create_cover");
    let uri = format!("/api/v1/transactions/{}", household.transaction);
    let (_, read) = api(&household.server, &household.admin, Method::GET, &uri, None).await;
    let pairs = pair_cases(&household).await;
    let of_pair = |name: &str, argument: &str| {
        let case = pairs.iter().find(|case| case.tool == name).unwrap();
        case.arguments[argument].clone()
    };
    let of_revision = async |id: Value| revision(&household, id.as_str().unwrap()).await;
    let bills = super::bills::bill_cases(&household).await;
    let of_bill = |name: &str, argument: &str| {
        let case = bills.iter().find(|case| case.tool == name).unwrap();
        case.arguments[argument].clone()
    };
    let uri = format!("/api/v1/bills?item={}", household.item);
    let (_, rent) = api(&household.server, &household.admin, Method::GET, &uri, None).await;
    let ids = BTreeMap::from([
        (
            "<the planned item's revision>",
            rent["plan_items"][0]["revision"].clone(),
        ),
        ("<item of the bill>", of_bill("answer_bills", "item_id")),
        ("<the item's revision>", of_bill("answer_bills", "revision")),
        ("<the name's candidate>", of_bill("set_buyer", "candidate")),
        (
            "<the card's id>",
            of_bill("set_account_holders", "account_id"),
        ),
        ("<transaction id>", json!(household.transaction)),
        ("<revision>", read["revision"].clone()),
        ("<member id>", json!(household.member)),
        ("<category id>", json!(household.category)),
        ("<group id>", json!(household.group)),
        ("<planned item id>", json!(household.item)),
        ("<account id>", json!(household.account)),
        ("<connection id>", json!(household.banks[0])),
        ("<item with money left>", cover["from"]["item"].clone()),
        ("<item that is over>", cover["to"].clone()),
        ("<cover id>", arguments("remove_cover")["cover_id"].clone()),
        (
            "<transaction kept>",
            of_pair("merge_transactions", "transaction_id"),
        ),
        (
            "<its duplicate>",
            of_pair("merge_transactions", "duplicate"),
        ),
        (
            "<revision of the one kept>",
            of_revision(of_pair("merge_transactions", "transaction_id")).await,
        ),
        (
            "<revision of its duplicate>",
            of_revision(of_pair("merge_transactions", "duplicate")).await,
        ),
        ("<source id>", of_pair("unmerge_transaction", "source")),
        (
            "<flagged transaction>",
            of_pair("dismiss_duplicate", "transaction_id"),
        ),
        (
            "<its candidate>",
            of_pair("dismiss_duplicate", "candidates")[0].clone(),
        ),
        ("<money out>", of_pair("create_transfer_link", "outflow")),
        ("<money in>", of_pair("create_transfer_link", "inflow")),
        (
            "<transfer link id>",
            of_pair("remove_transfer_link", "transfer_link_id"),
        ),
    ]);

    let mut shown = BTreeSet::new();
    for (name, arguments) in examples() {
        let arguments = filled(arguments, &ids);
        let answer = tool(&household.server, &household.admin, &name, arguments).await;
        if let Answer::Problem(problem) = answer {
            panic!("the guide's {name} is refused: {}", problem["detail"]);
        }
        shown.insert(name);
    }

    // A reading tool may have an example too, which ran above.
    let without: Vec<String> = listed_tools(&household.server, &household.admin)
        .await
        .iter()
        .filter(|tool| tool["annotations"]["readOnlyHint"] != true)
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .filter(|name| !shown.contains(name))
        .collect();
    assert_eq!(without, Vec::<String>::new());
}
