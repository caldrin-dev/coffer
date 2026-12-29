//! No request takes `null` without the document saying what that does: its operation has
//! `x-null-clears`, or is named below with why it needs none.

use std::collections::BTreeSet;

use serde_json::Value;

use super::clear::{clears, nullable, operation};
use super::document_json;

const COMPONENTS: &str = "#/components/schemas/";

/// The operations that take `null` and say nothing of it, and why.
const SAY_NOTHING: [(&str, &str); 12] = [
    (
        "createAccount",
        "a create: null is the same as leaving it out",
    ),
    (
        "createAccountForProviderAccount",
        "a create: null is the same as leaving it out",
    ),
    (
        "createAgentQuestion",
        "a create: null is the same as leaving it out",
    ),
    (
        "createCategory",
        "a create: null is the same as leaving it out",
    ),
    (
        "createCategoryGroup",
        "a create: null is the same as leaving it out",
    ),
    (
        "createPlanItem",
        "a create: null is the same as leaving it out",
    ),
    ("createRule", "a create: null is the same as leaving it out"),
    (
        "createTransaction",
        "a create: null is the same as leaving it out",
    ),
    (
        "mergeTransactions",
        "null in an expected revision is the same as leaving it out: none is checked",
    ),
    (
        "previewStatementImport",
        "a question, which changes nothing: null is the same as leaving it out",
    ),
    (
        "setBuyer",
        "its two fields are required, so there is no leaving one out; each says what its null means",
    ),
    (
        "whatIfForecast",
        "a question, which changes nothing: null is the same as leaving it out",
    ),
];

/// Where `schema`, sent at `at`, takes `null`: `$ref`, fields, lists, maps and alternatives
/// followed. `within` holds the components being read, so that one that holds itself ends.
fn nulls_below<'a>(
    document: &'a Value,
    at: &str,
    schema: &'a Value,
    within: &mut Vec<&'a str>,
    found: &mut BTreeSet<String>,
) {
    if let Some(reference) = schema["$ref"].as_str() {
        let name = reference.strip_prefix(COMPONENTS).unwrap();
        if !within.contains(&name) {
            within.push(name);
            let component = &document["components"]["schemas"][name];
            nulls_below(document, at, component, within, found);
            within.pop();
        }
    }
    let kind = &schema["type"];
    let kinds = kind
        .as_array()
        .map_or(std::slice::from_ref(kind), Vec::as_slice);
    if kinds.iter().any(|kind| kind == "null") {
        found.insert(at.to_owned());
    }
    for (name, field) in schema["properties"].as_object().into_iter().flatten() {
        let dot = if at.is_empty() { "" } else { "." };
        nulls_below(document, &format!("{at}{dot}{name}"), field, within, found);
    }
    for key in ["oneOf", "anyOf", "allOf"] {
        for part in schema[key].as_array().into_iter().flatten() {
            nulls_below(document, at, part, within, found);
        }
    }
    let listed = schema["prefixItems"].as_array().into_iter().flatten();
    for item in listed.chain([&schema["items"]]) {
        if !item.is_null() {
            nulls_below(document, &format!("{at}[]"), item, within, found);
        }
    }
    if schema["additionalProperties"].is_object() {
        let values = &schema["additionalProperties"];
        nulls_below(document, &format!("{at}.*"), values, within, found);
    }
}

/// Where the request of `operation` takes `null`.
fn takes_null_at(document: &Value, operation: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let bodies = operation["requestBody"]["content"].as_object();
    for body in bodies.into_iter().flat_map(serde_json::Map::values) {
        nulls_below(document, "", &body["schema"], &mut Vec::new(), &mut found);
    }
    found
}

/// A new request that takes `null` has to say what that does, for fields that are there.
#[test]
fn every_change_says_what_null_does() {
    let document = document_json();
    let mut silent = Vec::new();
    let mut excepted = BTreeSet::new();
    for path in document["paths"].as_object().unwrap().values() {
        for operation in path.as_object().unwrap().values() {
            let id = operation["operationId"].as_str().unwrap();
            let takes = takes_null_at(&document, operation);
            let named = SAY_NOTHING.iter().any(|(of, _)| *of == id);
            match clears(operation) {
                Some(cleared) => {
                    let fields = nullable(&document, operation);
                    assert!(cleared.is_subset(&fields), "{id}: {cleared:?}");
                }
                None if takes.is_empty() => {}
                None if named => {
                    excepted.insert(id);
                }
                None => silent.push(format!("{id}: {takes:?}")),
            }
        }
    }
    assert_eq!(silent, Vec::<String>::new());
    let stale: Vec<_> = SAY_NOTHING
        .iter()
        .filter(|(id, _)| !excepted.contains(id))
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(stale, Vec::<&str>::new(), "exceptions that excuse nothing");
    let of_one = clears(operation(&document, "updateTransaction")).unwrap();
    let of_many = of_one
        .iter()
        .map(|field| format!("operations[].patch.{field}"));
    let batch = operation(&document, "batchUpdateTransactions");
    assert_eq!(clears(batch).unwrap(), of_many.collect());
}
