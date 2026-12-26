//! Names every alternative of a union and says which field tells them apart, so a generated
//! client has a type for each and reads the one the answer names. The derived schemas have the
//! alternatives inline and say nothing of the field. Only the document changes, never what is
//! sent.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use utoipa::openapi::schema::{Discriminator, Schema};
use utoipa::openapi::{Components, OpenApi, Ref, RefOr};

/// The unions of v0.5.0. Their alternatives each hold one fixed value in the same field, as
/// `discriminator` would say, but `api_grows.py` takes the keyword for a change that breaks
/// clients of a release without it.
const RELEASED_WITHOUT_DISCRIMINATOR: [&str; 15] = [
    "AuditActorView",
    "Blocker",
    "Caution",
    "CoverSource",
    "EmergencyFundTarget",
    "FutureBlocker",
    "FutureCaution",
    "LineSource",
    "LookEntry",
    "NetWorthBlocker",
    "NetWorthCaution",
    "PlanSchedule",
    "RateCheck",
    "ViewedTransactionList",
    "ViewedTransactionPage",
];

/// Moves each alternative written inside a union to a schema named after both, such as
/// `CautionBalanceStale`, and gives the union its `discriminator`. An alternative that has
/// nothing to be named after, or whose name is taken, stays where it is.
pub(super) fn name_alternatives(document: &mut OpenApi) {
    let Some(components) = document.components.as_mut() else {
        return;
    };
    let taken: BTreeSet<String> = components.schemas.keys().cloned().collect();
    let mut named = BTreeMap::new();
    for (union, schema) in &mut components.schemas {
        let RefOr::T(Schema::OneOf(one_of)) = schema else {
            continue;
        };
        for alternative in &mut one_of.items {
            let RefOr::T(inline) = &*alternative else {
                continue;
            };
            let Some(name) = own_name(inline).map(|own| format!("{union}{}", pascal(&own))) else {
                continue;
            };
            if taken.contains(&name) || named.contains_key(&name) {
                continue;
            }
            let reference = RefOr::Ref(Ref::from_schema_name(name.as_str()));
            named.insert(name, std::mem::replace(alternative, reference));
        }
    }
    components.schemas.extend(named);
    discriminate(components);
}

fn discriminate(components: &mut Components) {
    let found: Vec<(String, Discriminator)> = components
        .schemas
        .iter()
        .filter(|(union, _)| !RELEASED_WITHOUT_DISCRIMINATOR.contains(&union.as_str()))
        .filter_map(|(union, schema)| Some((union.clone(), discriminator(schema, components)?)))
        .collect();
    for (union, discriminator) in found {
        match components.schemas.get_mut(&union) {
            Some(RefOr::T(Schema::OneOf(union))) => union.discriminator = Some(discriminator),
            Some(RefOr::T(Schema::AnyOf(union))) => union.discriminator = Some(discriminator),
            _ => {}
        }
    }
}

/// The field each alternative of `union` has with a value of its own, if all are named schemas.
fn discriminator(union: &RefOr<Schema>, components: &Components) -> Option<Discriminator> {
    let alternatives = match union {
        RefOr::T(Schema::OneOf(union)) => &union.items,
        RefOr::T(Schema::AnyOf(union)) => &union.items,
        _ => return None,
    };
    if alternatives.len() < 2 {
        return None;
    }
    let mut field = None;
    let mut mapping = BTreeMap::new();
    for alternative in alternatives {
        let RefOr::Ref(reference) = alternative else {
            return None;
        };
        let (_, name) = reference.ref_location.rsplit_once('/')?;
        let RefOr::T(schema) = components.schemas.get(name)? else {
            return None;
        };
        let (tag, value) = tag(schema)?;
        if *field.get_or_insert_with(|| tag.clone()) != tag
            || mapping
                .insert(value, reference.ref_location.clone())
                .is_some()
        {
            return None;
        }
    }
    Some(Discriminator::with_mapping(field?, mapping))
}

/// What tells an alternative from the others: the value of its tag, the one field it holds or
/// the one word it is.
fn own_name(alternative: &Schema) -> Option<String> {
    if let Some((_, value)) = tag(alternative) {
        return Some(value);
    }
    let Schema::Object(object) = alternative else {
        return None;
    };
    match (&object.required[..], only_text(object.enum_values.as_ref())) {
        ([only], None) if object.properties.len() == 1 => Some(only.clone()),
        ([], word) => word,
        _ => None,
    }
}

/// The first field `schema` always has with one fixed text, and that text.
fn tag(schema: &Schema) -> Option<(String, String)> {
    match schema {
        Schema::Object(object) => object.required.iter().find_map(|name| {
            let RefOr::T(Schema::Object(field)) = object.properties.get(name)? else {
                return None;
            };
            Some((name.clone(), only_text(field.enum_values.as_ref())?))
        }),
        Schema::AllOf(all) => all.items.iter().find_map(|part| match part {
            RefOr::T(part) => tag(part),
            RefOr::Ref(_) => None,
        }),
        _ => None,
    }
}

fn only_text(values: Option<&Vec<Value>>) -> Option<String> {
    match &values?[..] {
        [Value::String(only)] => Some(only.clone()),
        _ => None,
    }
}

/// `balance_stale` as `BalanceStale`.
fn pascal(text: &str) -> String {
    text.split('_')
        .flat_map(|word| {
            let mut letters = word.chars();
            let first = letters.next().map(|letter| letter.to_ascii_uppercase());
            first.into_iter().chain(letters)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use utoipa::openapi::OpenApi;

    use super::name_alternatives;

    #[test]
    fn a_name_that_is_taken_replaces_no_schema() {
        let alternative = |word: &str| {
            json!({"type": "object", "required": ["kind"],
                "properties": {"kind": {"type": "string", "enum": [word]}}})
        };
        let other = json!({"type": "string"});
        let mut document: OpenApi = serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Shapes", "version": "1"},
            "paths": {},
            "components": {"schemas": {
                "Shape": {"oneOf": [alternative("round"), alternative("flat"), alternative("flat")]},
                "ShapeRound": other,
            }},
        }))
        .unwrap();

        name_alternatives(&mut document);

        let written: Value = serde_json::to_value(&document).unwrap();
        let schemas = &written["components"]["schemas"];
        assert_eq!(schemas["ShapeRound"], other);
        assert_eq!(schemas["ShapeFlat"], alternative("flat"));
        assert_eq!(
            schemas["Shape"]["oneOf"],
            json!([
                alternative("round"),
                {"$ref": "#/components/schemas/ShapeFlat"},
                alternative("flat"),
            ])
        );
    }
}
