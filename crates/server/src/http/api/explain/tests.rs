use serde_json::{Map, Value, json};

use super::{Fault, FaultKind, Noun, Shape, Step};
use crate::http::api::extract::parse_json;
use crate::ledger::forecast::WhatIfRequest;

/// As many elements as fit in a body: two bytes each and a comma.
const MANY: usize = 85_000;

/// A list `strict`, whose objects take only `known` and must have it, and a list `loose`,
/// whose schema doesn't say whether another name is refused.
fn shape() -> Shape {
    let object = json!({
        "type": "object",
        "properties": {"known": {"type": "integer"}},
        "required": ["known"],
    });
    let mut strict = object.clone();
    strict["additionalProperties"] = json!(false);
    Shape {
        root: json!({
            "type": "object",
            "properties": {
                "loose": {"type": "array", "items": object},
                "strict": {"type": "array", "items": strict},
            },
        }),
        own: Map::new(),
        noun: Noun::Field,
        beside: Vec::new(),
    }
}

fn many(element: &Value) -> Value {
    Value::Array(vec![element.clone(); MANY])
}

/// Every fault kept of `sent`.
fn kept<'a>(shape: &'a Shape, sent: &Value, under: &[Step]) -> Vec<Fault<'a>> {
    let faults = shape.faults(sent, under);
    faults.certain.into_iter().chain(faults.uncertain).collect()
}

#[test]
fn however_many_elements_are_wrong_at_most_two_faults_are_kept() {
    let shape = shape();
    let extra = json!({"known": 1, "other": 1});
    let cases = [
        ("missing", json!({"strict": many(&json!({}))})),
        ("invalid", json!({"strict": many(&json!(1))})),
        ("unknown", json!({"strict": many(&extra)})),
        ("perhaps unknown", json!({"loose": many(&extra)})),
        (
            "both",
            json!({"loose": many(&extra), "strict": many(&json!({}))}),
        ),
    ];
    for (name, sent) in cases {
        let kept = kept(&shape, &sent, &[]).len();
        assert!((1..=2).contains(&kept), "{name}");
    }
}

#[test]
fn the_first_certain_fault_wins_over_an_earlier_uncertain_one() {
    let shape = shape();
    let extra = json!({"known": 1, "other": 1});
    let nowhere = serde_path_to_error::Track::new().path();
    assert_eq!(
        shape
            .explain(&json!({"loose": [extra, {}, {}], "strict": [1]}), &nowhere)
            .as_deref(),
        Some("`loose[1].known` is missing: it must be a whole number"),
        "a certain one"
    );
    assert_eq!(
        shape
            .explain(&json!({"loose": [{"known": 1}, extra, extra]}), &nowhere)
            .as_deref(),
        Some("a field of `loose[1]` is not recognised: it takes `known`"),
        "no certain one"
    );
}

#[test]
fn only_a_fault_where_the_parser_stopped_counts() {
    let shape = shape();
    let sent = json!({"loose": [{}], "strict": [{}, {"known": 1}, {"known": "x"}]});
    let under = [Step::Name("strict".to_owned()), Step::Index(2)];
    let faults = kept(&shape, &sent, &under);
    let [only] = &faults[..] else {
        panic!("one fault is there");
    };
    assert!(only.at.starts_with(&under));
    assert!(matches!(only.kind, FaultKind::Invalid(_)));
}

#[test]
fn a_body_full_of_wrong_items_is_told_the_first() {
    let body = json!({"items": many(&json!({}))}).to_string();
    let refused = parse_json::<WhatIfRequest>(body.as_bytes(), Noun::Field, &[]);
    let problem = format!("{:?}", refused.err());
    assert!(problem.contains("`items[0]."), "the first item is named");
    assert!(problem.len() < 1_000, "only one fault is told");
}

/// A number is refused for its size too, so the words must say which sizes are taken.
#[test]
fn a_whole_number_too_large_is_told_what_fits() {
    let shape = |schema: Value| Shape {
        root: json!({"type": "object", "properties": {"n": schema}}),
        own: Map::new(),
        noun: Noun::Field,
        beside: Vec::new(),
    };
    let nowhere = serde_path_to_error::Track::new().path();
    let cases = [
        (
            json!({"type": "integer", "format": "int32", "minimum": 0}),
            json!(4_294_967_296_u64),
            "a whole number from 0 to 4294967295",
        ),
        (
            json!({"type": "integer", "format": "int32"}),
            json!(2_147_483_648_u64),
            "a whole number from -2147483648 to 2147483647",
        ),
        (
            json!({"type": "integer", "format": "int64"}),
            json!(u64::MAX),
            "a whole number of at most 64 bits",
        ),
        (
            json!({"type": "integer", "format": "int64", "minimum": 0}),
            json!(-1),
            "a whole number from 0 to 18446744073709551615",
        ),
    ];
    for (schema, sent, expected) in cases {
        let told = shape(schema).explain(&json!({"n": sent}), &nowhere);
        assert_eq!(
            told,
            Some(format!("`n` is not valid: it must be {expected}"))
        );
    }
}
