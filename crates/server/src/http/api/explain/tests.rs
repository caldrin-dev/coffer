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

/// What a refusal must hold, whatever words are around it: the field at fault, what is wrong
/// with it and what it takes.
#[track_caller]
fn assert_told(told: Option<&str>, parts: [&str; 3], case: &str) {
    let told = told.unwrap_or_default();
    for part in parts {
        assert!(told.contains(part), "{case} must be told {part}");
    }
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
    let certain = shape.explain(&json!({"loose": [extra, {}, {}], "strict": [1]}), &nowhere);
    assert_told(
        certain.as_deref(),
        ["`loose[1].known`", "is missing", "whole number"],
        "a certain one",
    );
    let uncertain = shape.explain(&json!({"loose": [{"known": 1}, extra, extra]}), &nowhere);
    assert_told(
        uncertain.as_deref(),
        ["`loose[1]`", "is not recognised", "`known`"],
        "no certain one",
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
            "from 0 to 4294967295",
        ),
        (
            json!({"type": "integer", "format": "int32"}),
            json!(2_147_483_648_u64),
            "from -2147483648 to 2147483647",
        ),
        (
            json!({"type": "integer", "format": "int64"}),
            json!(u64::MAX),
            "from -9223372036854775808 to 9223372036854775807",
        ),
        (
            json!({"type": "integer", "format": "int64", "minimum": 0}),
            json!(-1),
            "from 0 to 18446744073709551615",
        ),
    ];
    for (schema, sent, bounds) in cases {
        let told = shape(schema).explain(&json!({"n": sent}), &nowhere);
        assert_told(told.as_deref(), ["`n`", "is not valid", bounds], bounds);
    }
}
