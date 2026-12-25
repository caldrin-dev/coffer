//! Puts the words of [`WORDS`] in a tool's schema, each at the places its row names.

use rmcp::model::JsonObject;
use serde_json::Value;

use super::words::WORDS;

/// `schema`, already on one line for each text, with what the table says for `tool`. A text no
/// row names in full stays as it is.
pub(super) fn worded(tool: &str, mut schema: JsonObject) -> JsonObject {
    each_text(&mut schema, tool, &mut |place, text| {
        WORDS
            .iter()
            .find(|(places, document, _)| {
                *document == text && places.split_whitespace().any(|named| named == place)
            })
            .map(|(_, _, words)| (*words).to_owned())
    });
    schema
}

/// Gives `change` each text a row can name, with its place, and puts what it answers in the
/// text's stead, an empty answer taking the text out. A place begins with the tool's name:
/// `.name` is a property, `[]` the items of a list and `|0` the first schema of a `oneOf`.
fn each_text(
    schema: &mut JsonObject,
    place: &str,
    change: &mut dyn FnMut(&str, &str) -> Option<String>,
) {
    let text = schema.get("description").and_then(Value::as_str);
    if let Some(words) = text.and_then(|text| change(place, text)) {
        if words.is_empty() {
            schema.remove("description");
        } else {
            schema.insert("description".to_owned(), Value::String(words));
        }
    }
    for (keyword, value) in schema.iter_mut() {
        match (keyword.as_str(), value) {
            ("properties", Value::Object(members)) => {
                for (name, member) in members {
                    if let Value::Object(member) = member {
                        each_text(member, &format!("{place}.{name}"), change);
                    }
                }
            }
            ("items", Value::Object(items)) => each_text(items, &format!("{place}[]"), change),
            ("oneOf", Value::Array(parts)) => {
                for (index, part) in parts.iter_mut().enumerate() {
                    if let Value::Object(part) = part {
                        each_text(part, &format!("{place}|{index}"), change);
                    }
                }
            }
            _ => {}
        }
    }
}

/// What is wrong with the table, `schemas` being every tool's before its words: each place a row
/// names must hold the row's text exactly, and belong to that row alone.
#[cfg(test)]
pub(super) fn wrong_rows(
    rows: &[super::words::Row],
    schemas: &[(&str, JsonObject)],
) -> Vec<String> {
    let mut texts = std::collections::BTreeMap::new();
    for (tool, schema) in schemas {
        each_text(&mut schema.clone(), tool, &mut |place, text| {
            texts.insert(place.to_owned(), text.to_owned());
            None
        });
    }
    let mut wrong = Vec::new();
    for (places, document, _) in rows {
        if places.trim().is_empty() {
            wrong.push(format!("no place for: {document}"));
        }
        for place in places.split_whitespace() {
            // Taken out, so that a second row for it finds nothing.
            match texts.remove(place) {
                Some(text) if text == *document => {}
                Some(text) => wrong.push(format!("{place} says: {text}")),
                None => wrong.push(format!("{place} has no text left for: {document}")),
            }
        }
    }
    wrong
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schema() -> JsonObject {
        let value = json!({"description": "All.", "properties": {
            "a": {"type": "string", "description": "One. Two."},
            "list": {"type": "array", "items": {"oneOf": [
                {"type": "string", "description": "One."},
                {"type": "integer", "description": "One."},
            ]}},
        }});
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn every_place_has_a_name_of_its_own() {
        let mut found = Vec::new();
        each_text(&mut schema(), "tool", &mut |place, text| {
            found.push(format!("{place}: {text}"));
            None
        });
        found.sort();
        assert_eq!(
            found,
            [
                "tool.a: One. Two.",
                "tool.list[]|0: One.",
                "tool.list[]|1: One.",
                "tool: All.",
            ]
        );
    }

    #[test]
    fn a_row_holds_at_every_place_it_names_or_is_wrong() {
        let schemas = [("tool", schema())];
        let wrong = |rows: &[super::super::words::Row]| wrong_rows(rows, &schemas).len();
        assert_eq!(wrong(&[("tool.list[]|0 tool.list[]|1", "One.", "")]), 0);
        // Part of a text, another tool, a place that isn't there, none, and one named twice.
        assert_eq!(wrong(&[("tool.a", "One.", "")]), 1);
        assert_eq!(wrong(&[("other.a", "One. Two.", "")]), 1);
        assert_eq!(wrong(&[("tool.list[]|0 tool.b", "One.", "")]), 1);
        assert_eq!(wrong(&[("", "One.", "")]), 1);
        assert_eq!(
            wrong(&[("tool.a", "One. Two.", ""), ("tool.a", "One. Two.", "2")]),
            1
        );
    }
}
