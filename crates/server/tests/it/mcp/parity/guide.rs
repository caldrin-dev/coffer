//! The words a model works from: how long each tool's description is, and that the calls
//! `docs/agent-usage.md` shows for the writing tools go through as they are written.

use std::collections::{BTreeMap, BTreeSet};

use axum::http::Method;
use serde_json::{Value, json};

use super::super::{Answer, tool};
use super::covers::cover_cases;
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
    let ids = BTreeMap::from([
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

    let writing: BTreeSet<String> = listed_tools(&household.server, &household.admin)
        .await
        .iter()
        .filter(|tool| tool["annotations"]["readOnlyHint"] != true)
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(shown, writing);
}
