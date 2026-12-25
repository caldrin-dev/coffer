//! That shortening a tool's schema changes its words and never what it accepts, and that what
//! was cut is still said.

use rmcp::model::JsonObject;
use serde_json::{Map, Value, json};

use super::super::schema::{Operation, shorter, unused_words};
use super::{CATALOGUE, EXCEPT_PLANNED, MONEY, rows};

/// Each tool's name with its arguments as the document has them.
fn documented() -> Vec<(&'static str, JsonObject)> {
    rows()
        .filter_map(|row| {
            let operation = Operation::find(row.operation).ok()?;
            Some((row.name, (row.input)(&operation).ok()?))
        })
        .collect()
}

/// Everything `schema` accepts, in one form however it is written: its alternatives, each of
/// one type and with every constraint but its words. Any keyword this doesn't know stays as it
/// is, so a difference in one shows.
fn accepted(schema: &Value, defs: &Value) -> Vec<Value> {
    let mut rest = schema.as_object().cloned().unwrap_or_default();
    rest.remove("description");
    rest.remove("$defs");
    if rest
        .get("format")
        .is_some_and(|format| [json!("int32"), json!("int64")].contains(format))
    {
        rest.remove("format");
    }
    if let Some(Value::String(target)) = rest.remove("$ref") {
        assert!(rest.is_empty(), "a reference with constraints beside it");
        let name = target.trim_start_matches("#/$defs/");
        return accepted(&defs[name], defs);
    }
    if let Some(Value::Array(parts)) = rest.remove("oneOf") {
        assert!(rest.is_empty(), "alternatives with constraints beside them");
        return sorted(parts.iter().flat_map(|part| accepted(part, defs)).collect());
    }
    if let Some(Value::Object(members)) = rest.get_mut("properties") {
        for member in members.values_mut() {
            *member = Value::Array(accepted(member, defs));
        }
    }
    if let Some(items) = rest.get_mut("items") {
        *items = Value::Array(accepted(items, defs));
    }
    if let Some(Value::Array(names)) = rest.remove("required")
        && !names.is_empty()
    {
        rest.insert("required".to_owned(), Value::Array(sorted(names)));
    }
    let types = match rest.remove("type") {
        Some(Value::Array(types)) => types,
        Some(one) => vec![one],
        None => return vec![Value::Object(rest)],
    };
    let values = rest.remove("enum");
    let of_type = |kind: Value| {
        let null = kind == "null";
        let mut one = if null { Map::new() } else { rest.clone() };
        if let Some(Value::Array(values)) = &values {
            let values: Vec<Value> = values
                .iter()
                .filter(|value| value.is_null() == null)
                .cloned()
                .collect();
            if values.is_empty() {
                return None;
            }
            if !null {
                one.insert("enum".to_owned(), Value::Array(sorted(values)));
            }
        }
        one.insert("type".to_owned(), kind);
        Some(Value::Object(one))
    };
    sorted(types.into_iter().filter_map(of_type).collect())
}

fn sorted(mut values: Vec<Value>) -> Vec<Value> {
    values.sort_by_key(Value::to_string);
    values
}

fn all_accepted(input: &JsonObject) -> Vec<Value> {
    let defs = input.get("$defs").cloned().unwrap_or(Value::Null);
    accepted(&Value::Object(input.clone()), &defs)
}

#[test]
fn a_shorter_schema_accepts_what_the_documents_does() {
    let documented = documented();
    assert_eq!(documented.len(), rows().count());
    for (name, input) in documented {
        let made = shorter(input.clone()).map_err(|error| error.0);
        let made = made.as_ref().map(all_accepted);
        assert_eq!(made, Ok(all_accepted(&input)), "{name}");
    }
}

/// The comparison above is worth what it can tell apart.
#[test]
fn the_comparison_sees_each_kind_of_difference() {
    let base = json!({"type": "object", "additionalProperties": false, "required": ["a"],
    "properties": {
        "a": {"type": "integer", "minimum": 1, "maximum": 9},
        "b": {"oneOf": [{"type": "string", "enum": ["x", "y"]}, {"type": "null"}]},
        "c": {"type": "string", "format": "date"},
    }});
    let of = |schema: &Value| accepted(schema, &Value::Null);
    let changed = |pointer: &str, value: Value| {
        let mut other = base.clone();
        if let Some(place) = other.pointer_mut(pointer) {
            *place = value;
        }
        other
    };
    for (pointer, value) in [
        ("/additionalProperties", json!(true)),
        ("/required", json!([])),
        ("/properties/a/minimum", json!(0)),
        ("/properties/a/maximum", json!(10)),
        ("/properties/a/type", json!("number")),
        (
            "/properties/b",
            json!({"type": "string", "enum": ["x", "y"]}),
        ),
        (
            "/properties/b",
            json!({"type": ["string", "null"], "enum": ["x", "y"]}),
        ),
        (
            "/properties/b",
            json!({"type": ["string", "null"], "enum": ["x", null]}),
        ),
        ("/properties/c/format", json!("uuid")),
        ("/properties/c", json!({"type": "string"})),
    ] {
        assert_ne!(of(&base), of(&changed(pointer, value)), "{pointer}");
    }
    let nullable = json!({"type": ["string", "null"], "enum": ["y", "x", null]});
    assert_eq!(of(&base), of(&changed("/properties/b", nullable)));
}

fn texts(schema: &Value, found: &mut Vec<String>) {
    match schema {
        Value::Object(object) => {
            for (keyword, value) in object {
                match value {
                    Value::String(text) if keyword == "description" => found.push(text.clone()),
                    _ => texts(value, found),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| texts(item, found)),
        _ => {}
    }
}

/// A row that matches nothing means the document says something new, which the tools now show
/// in full: look at the row again.
#[test]
fn every_word_taken_out_is_one_the_document_has() {
    let mut found = Vec::new();
    for (_, input) in documented() {
        texts(&Value::Object(input), &mut found);
    }
    assert_eq!(unused_words(&found), Vec::<&str>::new());
}

/// The schemas leave how to read an amount to the tool's description.
#[test]
fn a_tool_that_takes_an_amount_says_how_to_write_it() {
    let catalogue = CATALOGUE.as_ref().map_or_default(Vec::as_slice);
    assert_eq!(catalogue.len(), rows().count());
    for ((name, input), tool) in documented().iter().zip(catalogue) {
        let input = Value::Object(input.clone()).to_string();
        let description = tool.description.as_deref().unwrap_or_default();
        if input.contains("\"minor_units\"") {
            assert!(description.contains(MONEY), "{name}");
        }
        if input.contains("\"PlanDirection\"") {
            assert!(description.contains(EXCEPT_PLANNED), "{name}");
        }
    }
}
