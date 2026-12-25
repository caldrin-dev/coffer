//! A tool's schema made shorter without changing what it accepts: a client may put every
//! tool's in a model's context before anything is asked. What a definition says moves to where
//! it is used, so no client has to follow a reference, and texts lose what [`WORDS`] says an
//! agent reads elsewhere. The `OpenAPI` document keeps all of it.
//! `tools/inputs_tests.rs` compares each result with the schema it was made from.

use rmcp::model::JsonObject;
use serde_json::{Map, Value};

use super::words::WORDS;
use super::{DEFS_PREFIX, MissingFromDocument};

/// `input`, which refers to its own `$defs`, in fewer characters and without references.
pub(in super::super) fn shorter(mut input: JsonObject) -> Result<JsonObject, MissingFromDocument> {
    let defs = match input.remove("$defs") {
        Some(Value::Object(defs)) => defs,
        _ => Map::new(),
    };
    short_object(&input, &defs, &mut Vec::new())
}

/// `inside` names the definitions being written out, so that one holding itself is refused
/// and not followed for ever.
fn short<'a>(
    schema: &'a Value,
    defs: &'a JsonObject,
    inside: &mut Vec<&'a str>,
) -> Result<Value, MissingFromDocument> {
    match schema {
        Value::Object(object) => short_object(object, defs, inside).map(Value::Object),
        other => Ok(other.clone()),
    }
}

fn short_object<'a>(
    schema: &'a JsonObject,
    defs: &'a JsonObject,
    inside: &mut Vec<&'a str>,
) -> Result<JsonObject, MissingFromDocument> {
    let mut made = JsonObject::new();
    let mut said = String::new();
    for (keyword, value) in schema {
        match (keyword.as_str(), value) {
            ("description", Value::String(text)) => said = short_text(text),
            // Not JSON Schema's, and nothing a model can use: the bounds are keywords of their own.
            ("format", Value::String(format)) if format == "int32" || format == "int64" => {}
            ("required", Value::Array(names)) if names.is_empty() => {}
            ("properties", Value::Object(members)) => {
                let members = members
                    .iter()
                    .map(|(name, member)| Ok((name.clone(), short(member, defs, inside)?)))
                    .collect::<Result<JsonObject, _>>()?;
                made.insert(keyword.clone(), Value::Object(members));
            }
            ("oneOf" | "anyOf" | "allOf", Value::Array(parts)) => {
                let parts = parts
                    .iter()
                    .map(|part| short(part, defs, inside))
                    .collect::<Result<Vec<_>, _>>()?;
                made.insert(keyword.clone(), Value::Array(parts));
            }
            ("items", items) => {
                made.insert(keyword.clone(), short(items, defs, inside)?);
            }
            ("$ref", Value::String(_)) => {}
            _ => {
                made.insert(keyword.clone(), value.clone());
            }
        }
    }
    if let Some(target) = schema.get("$ref").and_then(Value::as_str) {
        let name = target.strip_prefix(DEFS_PREFIX).unwrap_or(target);
        let definition = defs
            .get(name)
            .and_then(Value::as_object)
            .filter(|_| !inside.contains(&name))
            .ok_or_else(|| MissingFromDocument(format!("schema {name} to write out")))?;
        inside.push(name);
        let mut definition = short_object(definition, defs, inside)?;
        inside.pop();
        // Where it is used first, then what holds everywhere: neither replaces the other.
        if let Some(Value::String(everywhere)) = definition.remove("description") {
            if !said.is_empty() {
                said.push(' ');
            }
            said.push_str(&everywhere);
        }
        made.extend(definition);
    }
    if !said.is_empty() {
        made.insert("description".to_owned(), Value::String(said));
    }
    Ok(or_null(made))
}

/// `oneOf` a schema or `null`, as that schema with `null` among its types.
fn or_null(mut schema: JsonObject) -> JsonObject {
    if schema.len() != 1 {
        return schema;
    }
    let Some(Value::Array(parts)) = schema.get_mut("oneOf") else {
        return schema;
    };
    let null = serde_json::json!({"type": "null"});
    let [Value::Object(one), other] = parts.as_mut_slice() else {
        return schema;
    };
    if *other != null {
        return schema;
    }
    if let Some(Value::Array(variants)) = one.get_mut("oneOf") {
        variants.push(null);
        return std::mem::take(one);
    }
    let Some(Value::String(kind)) = one.get("type").cloned() else {
        return schema;
    };
    one.insert("type".to_owned(), serde_json::json!([kind, "null"]));
    if let Some(Value::Array(values)) = one.get_mut("enum") {
        values.push(Value::Null);
    }
    std::mem::take(one)
}

/// `text` on one line, as a paragraph reads, without the words said elsewhere.
fn short_text(text: &str) -> String {
    let mut short = on_one_line(text);
    for (document, tool) in WORDS {
        if short.contains(document) {
            short = short.replace(document, tool);
        }
    }
    short.trim().to_owned()
}

fn on_one_line(text: &str) -> String {
    text.replace('\n', " ")
}

/// The rows of [`WORDS`] that change none of `texts`, each a text of a schema: the document
/// says something else now, so what a tool says has to be looked at again.
#[cfg(test)]
pub(in super::super) fn unused_words(texts: &[String]) -> Vec<&'static str> {
    let mut unused: Vec<&str> = WORDS.iter().map(|(document, _)| *document).collect();
    for text in texts {
        let mut short = on_one_line(text);
        for (document, tool) in WORDS {
            if short.contains(document) {
                short = short.replace(document, tool);
                unused.retain(|row| row != document);
            }
        }
    }
    unused
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(value: Value) -> JsonObject {
        match value {
            Value::Object(object) => object,
            _ => JsonObject::new(),
        }
    }

    /// A definition's text joins the one where it is used: a warning in either stays.
    #[test]
    fn both_texts_of_a_reference_stay() {
        let input = object(json!({
            "properties": {"kind": {"oneOf": [
                {"$ref": "#/$defs/Kind", "description": "Said\nhere."},
                {"type": "null"},
            ]}},
            "$defs": {"Kind": {"type": "string", "enum": ["a"], "description": "Said there."}},
        }));
        let made = shorter(input).map_err(|error| error.0);
        let expected = json!({"properties": {"kind": {
            "type": ["string", "null"], "enum": ["a", null],
            "description": "Said here. Said there.",
        }}});
        assert_eq!(made, Ok(object(expected)));
    }

    #[test]
    fn an_argument_named_like_a_keyword_stays() {
        let input = object(json!({"properties": {
            "description": {"type": "string"}, "format": {"type": "integer", "format": "int32"},
        }}));
        let made = shorter(input).map_err(|error| error.0);
        let expected = json!({"properties": {
            "description": {"type": "string"}, "format": {"type": "integer"},
        }});
        assert_eq!(made, Ok(object(expected)));
    }

    #[test]
    fn a_definition_that_holds_itself_is_refused() {
        let input = object(json!({
            "properties": {"tree": {"$ref": "#/$defs/Tree"}},
            "$defs": {"Tree": {"type": "array", "items": {"$ref": "#/$defs/Tree"}}},
        }));
        let made = shorter(input).map_err(|error| error.0);
        assert_eq!(made, Err("schema Tree to write out".to_owned()));
    }
}
