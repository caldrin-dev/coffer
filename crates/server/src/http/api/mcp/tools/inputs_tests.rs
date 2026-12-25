//! That shortening a tool's schema changes its words and never what it accepts, and that what
//! was cut is still said.

mod accepts;

use accepts::accepts;
use rmcp::model::JsonObject;
use serde_json::{Value, json};

use super::super::schema::{Operation, shorter, wrong_words};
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

#[test]
fn a_shorter_schema_accepts_what_the_documents_does() {
    let documented = documented();
    assert_eq!(documented.len(), rows().count());
    for (name, input) in documented {
        let expected = accepts(&input);
        assert!(expected.is_ok(), "{name} can't be compared: {expected:?}");
        assert_eq!(accepts(&shorter(name, input)), expected, "{name}");
    }
}

fn accepted(schema: &Value) -> Result<accepts::Accepts, String> {
    accepts(&schema.as_object().cloned().unwrap_or_default())
}

/// The comparison above is worth what it can tell apart.
#[test]
fn the_comparison_sees_each_kind_of_difference() {
    let base = json!({"type": "object", "additionalProperties": false, "required": ["a"],
    "properties": {
        "a": {"type": "integer", "minimum": 1, "maximum": 9, "default": 5},
        "b": {"oneOf": [{"type": "string", "enum": ["x", "y"]}, {"type": "null"}]},
        "c": {"type": "string", "format": "date"},
    }});
    let changed = |pointer: &str, value: Value| {
        let mut other = base.clone();
        if let Some(place) = other.pointer_mut(pointer) {
            *place = value;
        }
        accepted(&other)
    };
    let expected = accepted(&base);
    assert!(expected.is_ok(), "{expected:?}");
    for (pointer, value) in [
        ("/additionalProperties", json!(true)),
        ("/required", json!([])),
        ("/properties/a/minimum", json!(0)),
        ("/properties/a/maximum", json!(10)),
        ("/properties/a/default", json!(6)),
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
        assert_ne!(changed(pointer, value), expected, "{pointer}");
    }
    let nullable = json!({"type": ["string", "null"], "enum": ["y", "x", null]});
    assert_eq!(changed("/properties/b", nullable), expected);
}

/// What a careless rule would make of each shape `schema/shorter.rs` has to leave alone.
#[test]
fn the_comparison_refuses_a_wrong_result_of_each_shape() {
    let or_null = |one: Value| json!({"oneOf": [one, {"type": "null"}]});
    let few = json!({"$ref": "#/$defs/Few"});
    for (shape, document, wrong) in [
        (
            "a constant or null",
            or_null(json!({"type": "string", "const": "x"})),
            json!({"type": ["string", "null"], "const": "x"}),
        ),
        (
            "allOf or null",
            or_null(json!({"type": "string", "allOf": [{"type": "string"}]})),
            json!({"type": ["string", "null"], "allOf": [{"type": "string"}]}),
        ),
        (
            "anyOf or null",
            or_null(json!({"type": "string", "anyOf": [{"type": "string"}]})),
            json!({"type": ["string", "null"], "anyOf": [{"type": "string"}]}),
        ),
        (
            "null twice",
            or_null(json!({"type": ["string", "null"]})),
            json!({"type": ["string", "null"]}),
        ),
        (
            "a choice of null twice",
            or_null(json!({"type": ["string", "null"], "enum": ["x", null]})),
            json!({"type": ["string", "null"], "enum": ["x", null]}),
        ),
        (
            "alternatives with null inside alternatives",
            or_null(or_null(json!({"type": ["string", "null"]}))),
            json!({"oneOf": [{"type": ["string", "null"]}, {"type": "null"}, {"type": "null"}]}),
        ),
        (
            "a stricter bound beside a reference",
            json!({"$ref": "#/$defs/Few", "maximum": 5}),
            json!({"type": "integer", "maximum": 9}),
        ),
        (
            "properties beside a reference to a closed object",
            json!({"$ref": "#/$defs/Closed", "properties": {"b": {"type": "string"}}}),
            json!({"type": "object", "additionalProperties": false,
                   "properties": {"b": {"type": "string"}}}),
        ),
        (
            "a reference in additionalProperties",
            json!({"type": "object", "additionalProperties": few}),
            json!({"type": "object", "additionalProperties": {"type": "integer"}}),
        ),
        (
            "a reference in items",
            json!({"type": "array", "items": few}),
            json!({"type": "array", "items": {"type": "integer"}}),
        ),
    ] {
        let document = json!({"properties": {"a": document}, "$defs": {
            "Few": {"type": "integer", "maximum": 9},
            "Closed": {"type": "object", "additionalProperties": false},
        }});
        let expected = accepted(&document);
        assert!(expected.is_ok(), "{shape}: {expected:?}");
        let wrong = json!({"properties": {"a": wrong}});
        assert_ne!(accepted(&wrong), expected, "{shape}");
    }
}

/// Two schemas it can't read must never pass for the same.
#[test]
fn what_cannot_be_compared_is_an_error() {
    for schema in [
        json!({"$ref": "#/$defs/Tree"}),
        json!({"$ref": "#/$defs/Gone"}),
        json!({"type": "object", "additionalProperties": {"$ref": "#/$defs/Gone"}}),
        json!({"type": "object", "patternProperties": {"^x": {"type": "string"}}}),
        json!({"not": {"type": "string"}}),
        json!({"type": "text"}),
        json!({"type": "string", "enum": ["x"], "const": "x"}),
        json!({"oneOf": [{"type": "integer"}, {"type": "number"}]}),
        json!(null),
    ] {
        let input = json!({"properties": {"a": schema}, "$defs": {
            "Tree": {"type": "array", "items": {"$ref": "#/$defs/Tree"}},
        }});
        assert!(accepted(&input).is_err(), "{schema}");
    }
}

/// A row must hold at every place it names: the document says something else now, so what the
/// tool says has to be looked at again.
#[test]
fn every_text_a_row_names_is_the_documents() {
    assert_eq!(wrong_words(documented()), Vec::<String>::new());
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
