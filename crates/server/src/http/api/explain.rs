//! What was wrong with a refused request, in words made only of the schema's own names, of
//! positions and of what was expected. A value, or a name the schema doesn't have, is never
//! part of them: a caller may have put a credential there.
//!
//! The types' own `Deserialize` decides what is refused. This only looks for the reason
//! afterwards, by holding what was sent to the schema, because the parser's message may
//! quote input and stops at the edge of a tagged object.

use std::fmt::Write as _;
use std::sync::LazyLock;

use coffer_domain::ids::AccountId;
use coffer_domain::plan::strict_date;
use serde_json::{Map, Value, json};
use serde_path_to_error::Segment;
use utoipa::openapi::path::ParameterIn;
use utoipa::{IntoParams, ToSchema};

use super::openapi;

const COMPONENT_PREFIX: &str = "#/components/schemas/";

/// The patterns of the document's schemas, in words.
const PATTERNS: &[(&str, &str)] = &[
    (
        "^[A-Z]{3}$",
        "an ISO 4217 currency code in capitals, such as USD",
    ),
    (
        "^[0-9]{4}-(0[1-9]|1[0-2])$",
        "a month written YYYY-MM, such as 2026-10",
    ),
    (
        "^(this_month|next_month|[0-9]{4}-(0[1-9]|1[0-2]))$",
        "`this_month`, `next_month` or one of those two months written YYYY-MM",
    ),
];

static DOCUMENTED: LazyLock<Value> = LazyLock::new(|| {
    serde_json::to_value(openapi::document()).map_or(Value::Null, |mut document| {
        document["components"]["schemas"].take()
    })
});

/// What the names at the root of a request are called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Noun {
    /// Of a request body.
    Field,
    /// Of a path or a query string.
    Parameter,
    /// Of a tool call.
    Argument,
}

/// One step from the root of a request, a name being always one of the schema's.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Name(String),
    Index(usize),
}

/// Something the schema doesn't allow.
struct Fault {
    at: Vec<Step>,
    /// Whether the schema says it is refused, rather than only leaving it out.
    certain: bool,
    kind: FaultKind,
}

enum FaultKind {
    Missing { expected: String },
    Unknown { names: Vec<String> },
    Invalid { expected: String },
}

/// The shape a request must have.
pub(super) struct Shape {
    root: Value,
    own: Map<String, Value>,
    noun: Noun,
    /// Names the root takes that aren't in `root`.
    beside: Vec<String>,
}

/// What a schema asks of one value.
enum Asked<'a> {
    Nothing,
    Schema(&'a Value),
    /// A tagged object whose tag is missing (`false`) or not one of these.
    Tag(&'a str, Vec<&'a str>, bool),
}

impl Shape {
    pub(super) fn of_body<T: ToSchema>(noun: Noun, beside: &[String]) -> Self {
        let mut schemas = Vec::new();
        T::schemas(&mut schemas);
        Self {
            root: serde_json::to_value(T::schema()).unwrap_or(Value::Null),
            own: schemas
                .into_iter()
                .filter_map(|(name, schema)| Some((name, serde_json::to_value(schema).ok()?)))
                .collect(),
            noun,
            beside: beside.to_vec(),
        }
    }

    pub(super) fn of_parameters<T: IntoParams>(location: &ParameterIn, noun: Noun) -> Self {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for parameter in T::into_params(|| Some(location.clone())) {
            let Ok(described) = serde_json::to_value(&parameter) else {
                continue;
            };
            let mut schema = described["schema"].clone();
            if let (Some(schema), Some(words)) =
                (schema.as_object_mut(), described.get("description"))
            {
                schema.insert("description".to_owned(), words.clone());
            }
            if described["required"] == true {
                required.push(parameter.name.clone());
            }
            properties.insert(parameter.name, schema);
        }
        Self {
            root: json!({"type": "object", "properties": properties, "required": required}),
            own: Map::new(),
            noun,
            beside: Vec::new(),
        }
    }

    /// Why `sent` was refused at `path`, or `None` when the schema has no answer.
    pub(super) fn explain(&self, sent: &Value, path: &serde_path_to_error::Path) -> Option<String> {
        let (at, schema) = self.known(sent, path);
        let mut faults = Vec::new();
        self.check(&self.root, sent, &mut Vec::new(), &mut faults);
        faults.retain(|fault| fault.at.starts_with(&at));
        let found = faults
            .iter()
            .find(|fault| fault.certain)
            .or_else(|| faults.first());
        if let Some(fault) = found {
            return Some(self.words(&fault.at, &fault.kind));
        }
        if at.is_empty() {
            return None;
        }
        let expected = self.expected(schema?);
        Some(self.words(&at, &FaultKind::Invalid { expected }))
    }

    /// Why a query string or a path was refused at `path`: its values are text, so only
    /// `given`, the names in it, can be held to the schema.
    pub(super) fn explain_text(
        &self,
        given: &[String],
        path: &serde_path_to_error::Path,
    ) -> Option<String> {
        let (at, schema) = self.known(&Value::Null, path);
        let schema = schema?;
        if !at.is_empty() {
            let expected = self.expected(schema);
            return Some(self.words(&at, &FaultKind::Invalid { expected }));
        }
        let missing = required(schema).find(|name| !given.iter().any(|one| one == name))?;
        let expected = self.expected(&schema["properties"][missing]);
        let at = [Step::Name(missing.to_owned())];
        Some(self.words(&at, &FaultKind::Missing { expected }))
    }

    /// As much of `path` as the schema has names for, and the schema there.
    fn known<'a>(
        &'a self,
        sent: &'a Value,
        path: &serde_path_to_error::Path,
    ) -> (Vec<Step>, Option<&'a Value>) {
        let (mut at, mut schema, mut value) = (Vec::new(), &self.root, sent);
        for segment in path {
            let Asked::Schema(asked) = self.asked(schema, value) else {
                break;
            };
            match segment {
                Segment::Map { key } => {
                    let Some(next) = asked["properties"].get(key) else {
                        break;
                    };
                    at.push(Step::Name(key.clone()));
                    (schema, value) = (next, &value[key.as_str()]);
                }
                Segment::Seq { index } if asked.get("items").is_some() => {
                    at.push(Step::Index(*index));
                    (schema, value) = (&asked["items"], &value[*index]);
                }
                Segment::Seq { .. } | Segment::Enum { .. } | Segment::Unknown => break,
            }
        }
        (at, Some(schema))
    }

    fn component<'a>(&'a self, schema: &Value) -> Option<&'a Value> {
        let name = schema
            .get("$ref")?
            .as_str()?
            .strip_prefix(COMPONENT_PREFIX)?;
        self.own.get(name).or_else(|| DOCUMENTED.get(name))
    }

    /// `schema` with its references followed.
    fn followed<'a>(&'a self, mut schema: &'a Value) -> Option<&'a Value> {
        while schema.get("$ref").is_some() {
            schema = self.component(schema)?;
        }
        Some(schema)
    }

    fn asked<'a>(&'a self, schema: &'a Value, value: &Value) -> Asked<'a> {
        let Some(schema) = self.followed(schema) else {
            return Asked::Nothing;
        };
        let Some(variants) = schema["oneOf"].as_array() else {
            return Asked::Schema(schema);
        };
        let others = self.not_null(variants);
        if value.is_null() && others.len() < variants.len() {
            return Asked::Nothing;
        }
        if let [only] = others[..] {
            return self.asked(only, value);
        }
        let Some((tag, options)) = tag_of(&others) else {
            return Asked::Nothing;
        };
        if !value.is_object() {
            return Asked::Schema(schema);
        }
        match value.get(tag) {
            None => Asked::Tag(tag, options, false),
            Some(sent) => options
                .iter()
                .position(|option| sent == option)
                .map_or(Asked::Tag(tag, options.clone(), true), |index| {
                    Asked::Schema(others[index])
                }),
        }
    }

    fn not_null<'a>(&'a self, variants: &'a [Value]) -> Vec<&'a Value> {
        variants
            .iter()
            .filter_map(|variant| self.followed(variant))
            .filter(|variant| variant["type"] != "null")
            .collect()
    }

    fn check(&self, schema: &Value, value: &Value, at: &mut Vec<Step>, faults: &mut Vec<Fault>) {
        let asked = match self.asked(schema, value) {
            Asked::Nothing => return,
            Asked::Tag(tag, options, sent) => {
                let expected = one_of(&options);
                let kind = if sent {
                    FaultKind::Invalid { expected }
                } else {
                    FaultKind::Missing { expected }
                };
                at.push(Step::Name(tag.to_owned()));
                faults.push(Fault {
                    at: at.clone(),
                    certain: true,
                    kind,
                });
                at.pop();
                return;
            }
            Asked::Schema(asked) => asked,
        };
        if !allows(asked, value) {
            faults.push(Fault {
                at: at.clone(),
                certain: true,
                kind: FaultKind::Invalid {
                    expected: self.expected(schema),
                },
            });
            return;
        }
        match value {
            Value::Object(sent) => self.check_members(asked, sent, at, faults),
            Value::Array(sent) if asked.get("items").is_some() => {
                for (index, item) in sent.iter().enumerate() {
                    at.push(Step::Index(index));
                    self.check(&asked["items"], item, at, faults);
                    at.pop();
                }
            }
            _ => {}
        }
    }

    fn check_members(
        &self,
        asked: &Value,
        sent: &Map<String, Value>,
        at: &mut Vec<Step>,
        faults: &mut Vec<Fault>,
    ) {
        let Some(properties) = asked["properties"].as_object() else {
            return;
        };
        if sent.keys().any(|name| !properties.contains_key(name)) {
            faults.push(Fault {
                at: at.clone(),
                certain: asked["additionalProperties"] == false,
                kind: FaultKind::Unknown {
                    names: properties.keys().cloned().collect(),
                },
            });
        }
        for name in required(asked).filter(|name| !sent.contains_key(*name)) {
            at.push(Step::Name(name.to_owned()));
            faults.push(Fault {
                at: at.clone(),
                certain: true,
                kind: FaultKind::Missing {
                    expected: self.expected(&properties[name]),
                },
            });
            at.pop();
        }
        for (name, schema) in properties {
            if let Some(value) = sent.get(name) {
                at.push(Step::Name(name.clone()));
                self.check(schema, value, at, faults);
                at.pop();
            }
        }
    }

    /// What `schema` takes, in words.
    fn expected(&self, schema: &Value) -> String {
        let Some(asked) = self.followed(schema) else {
            return "what the operation documents".to_owned();
        };
        if let Some(variants) = asked["oneOf"].as_array() {
            let others = self.not_null(variants);
            let words = match (&others[..], tag_of(&others)) {
                ([only], _) => self.expected(only),
                (_, Some((tag, options))) => {
                    format!("an object whose `{tag}` is {}", one_of(&options))
                }
                _ => "what the operation documents".to_owned(),
            };
            return or_null(words, others.len() < variants.len());
        }
        let nullable = asked["type"]
            .as_array()
            .is_some_and(|types| types.iter().any(|one| one == "null"));
        or_null(plain(asked, schema), nullable)
    }

    fn words(&self, at: &[Step], kind: &FaultKind) -> String {
        let path = written(at);
        let named = match (self.noun, at) {
            (_, []) => String::new(),
            (Noun::Parameter, _) => format!("the `{path}` parameter"),
            (Noun::Argument, [_]) => format!("the `{path}` argument"),
            _ => format!("`{path}`"),
        };
        match kind {
            FaultKind::Missing { expected } => format!("{named} is missing: it must be {expected}"),
            FaultKind::Invalid { expected } if at.is_empty() => {
                format!("the request must be {expected}")
            }
            FaultKind::Invalid { expected } => {
                format!("{named} is not valid: it must be {expected}")
            }
            FaultKind::Unknown { names } if at.is_empty() => {
                let all: Vec<&str> = self
                    .beside
                    .iter()
                    .chain(names)
                    .map(String::as_str)
                    .collect();
                unrecognised(self.noun, &all)
            }
            FaultKind::Unknown { names } => format!(
                "a field of `{path}` is not recognised: it takes {}",
                listed(names)
            ),
        }
    }
}

/// That a name at the root isn't one of `names`.
pub(super) fn unrecognised(noun: Noun, names: &[&str]) -> String {
    let (one, whose) = match noun {
        Noun::Field => ("a field", "this operation"),
        Noun::Parameter => ("a query parameter", "this operation"),
        Noun::Argument => ("an argument", "this tool"),
    };
    if names.is_empty() {
        return format!("{one} is not recognised: {whose} takes none");
    }
    format!("{one} is not recognised: {whose} takes {}", listed(names))
}

fn required(schema: &Value) -> impl Iterator<Item = &str> {
    schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// The member that says which of `variants` an object is, with its value in each.
fn tag_of<'a>(variants: &[&'a Value]) -> Option<(&'a str, Vec<&'a str>)> {
    let value = |variant: &'a Value, name: &str| match variant["properties"][name]["enum"]
        .as_array()?
        .as_slice()
    {
        [Value::String(only)] => Some(only.as_str()),
        _ => None,
    };
    let first = variants.first()?["properties"].as_object()?;
    first.keys().find_map(|name| {
        let values = variants.iter().map(|variant| value(variant, name));
        Some((name.as_str(), values.collect::<Option<Vec<_>>>()?))
    })
}

/// Whether `value` is of the type, and one of the values, `schema` has.
fn allows(schema: &Value, value: &Value) -> bool {
    if let Some(values) = schema["enum"].as_array() {
        return values.contains(value);
    }
    if schema.get("oneOf").is_some() {
        return value.is_object();
    }
    let within = |bound: &str, holds: fn(i128, i128) -> bool| {
        let bound = schema[bound].as_i64().map(i128::from);
        let number = value.as_i64().map(i128::from);
        let number = number.or_else(|| value.as_u64().map(i128::from));
        bound.is_none_or(|bound| number.is_some_and(|number| holds(number, bound)))
    };
    let is = |kind: &str| match kind {
        "null" => value.is_null(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "boolean" => value.is_boolean(),
        "integer" => {
            (value.is_i64() || value.is_u64())
                && within("minimum", |number, bound| number >= bound)
                && within("maximum", |number, bound| number <= bound)
        }
        "string" => value.as_str().is_some_and(|text| in_format(schema, text)),
        _ => true,
    };
    match &schema["type"] {
        Value::String(kind) => is(kind),
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).any(is),
        _ => true,
    }
}

fn in_format(schema: &Value, text: &str) -> bool {
    match schema["format"].as_str() {
        Some("uuid") => text.parse::<AccountId>().is_ok(),
        Some("date") => strict_date::parse(text).is_some(),
        _ => true,
    }
}

/// What `asked`, a schema that is neither a reference nor a choice, takes. `described` is
/// what led to it.
fn plain(asked: &Value, described: &Value) -> String {
    if let Some(values) = asked["enum"].as_array() {
        let values: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
        return one_of(&values);
    }
    let kind = match &asked["type"] {
        Value::Array(kinds) => kinds.iter().find(|one| *one != "null"),
        kind => Some(kind),
    };
    match kind.and_then(Value::as_str) {
        Some("object") => {
            let members: Vec<&str> = required(asked).collect();
            if members.is_empty() {
                "an object".to_owned()
            } else {
                format!("an object with {}", listed(&members))
            }
        }
        Some("array") => "a list".to_owned(),
        Some("boolean") => "`true` or `false`".to_owned(),
        Some("integer") => match (asked["minimum"].as_i64(), asked["maximum"].as_i64()) {
            (Some(least), Some(most)) => format!("a whole number from {least} to {most}"),
            (Some(least), None) => format!("a whole number of {least} or more"),
            _ => "a whole number".to_owned(),
        },
        Some("string") => text(asked, described),
        _ => "what the operation documents".to_owned(),
    }
}

fn text(asked: &Value, described: &Value) -> String {
    match asked["format"].as_str() {
        Some("uuid") => return "an id (a UUID) coffer gave".to_owned(),
        Some("date") => return "a date written YYYY-MM-DD".to_owned(),
        _ => {}
    }
    if let Some(pattern) = asked["pattern"].as_str() {
        return PATTERNS
            .iter()
            .find(|(known, _)| *known == pattern)
            .map_or("text in the documented form", |(_, words)| words)
            .to_owned();
    }
    let words = described["description"]
        .as_str()
        .or_else(|| asked["description"].as_str());
    words.map_or_else(
        || "text".to_owned(),
        |words| {
            let words: Vec<&str> = words.split_whitespace().collect();
            format!("text: {}", words.join(" "))
        },
    )
}

fn or_null(words: String, nullable: bool) -> String {
    if nullable {
        format!("{words}, or `null`")
    } else {
        words
    }
}

fn one_of(values: &[&str]) -> String {
    match values {
        [only] => format!("`{only}`"),
        _ => format!("one of {}", listed(values)),
    }
}

fn listed<T: AsRef<str>>(names: &[T]) -> String {
    let quoted: Vec<String> = names
        .iter()
        .map(|name| format!("`{}`", name.as_ref()))
        .collect();
    quoted.join(", ")
}

fn written(at: &[Step]) -> String {
    let mut path = String::new();
    for step in at {
        match step {
            Step::Name(name) => {
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(name);
            }
            // Writing to a `String` can't fail.
            Step::Index(index) => {
                let _ = write!(path, "[{index}]");
            }
        }
    }
    path
}
