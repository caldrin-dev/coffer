//! A tool call's arguments, read into the very types the API's handlers take, with the
//! API's rule for a rejection: it says which documented argument is at fault and what it
//! takes, never what was sent.

use rmcp::model::JsonObject;
use serde::de::DeserializeOwned;
use serde_json::Value;
use utoipa::openapi::path::ParameterIn;
use utoipa::{IntoParams, ToSchema};

use super::schema::IDEMPOTENCY_KEY;
use crate::http::api::explain::{Noun, Shape, unrecognised};
use crate::http::api::extract::{TypedJsonBytes, documented, loggable_path, parse_json};
use crate::http::idempotency::IdempotencyKey;
use crate::http::problem::Problem;

const KEY_INVALID: &str =
    "the `idempotency_key` argument must be 1 to 128 visible ASCII characters";
const NOT_VALID: &str = "the arguments are not valid for this tool";

/// What is left of a call's arguments.
#[derive(Debug, Default)]
pub(super) struct Arguments {
    left: JsonObject,
    /// The names asked for so far, to list when one isn't recognised.
    known: Vec<String>,
    /// The name the tool fills in itself, which a caller isn't told to send.
    filled: Option<&'static str>,
}

impl Arguments {
    pub(super) fn new(arguments: Option<JsonObject>) -> Self {
        Self {
            left: arguments.unwrap_or_default(),
            ..Self::default()
        }
    }

    /// Takes the arguments `T` documents and reads them into it.
    pub(super) fn take<T>(&mut self, location: &ParameterIn) -> Result<T, Problem>
    where
        T: DeserializeOwned + IntoParams,
    {
        let names = documented::<T>(location);
        let mut taken = JsonObject::new();
        for name in &names {
            if let Some(value) = self.left.remove(name) {
                taken.insert(name.clone(), value);
            }
        }
        let sent = Value::Object(taken);
        let read = serde_path_to_error::deserialize(&sent).map_err(|error| {
            let path = loggable_path(error.path(), |name| names.iter().any(|known| known == name));
            tracing::debug!(path = %path, "tool arguments rejected");
            let detail =
                Shape::of_parameters::<T>(location, Noun::Argument).explain(&sent, error.path());
            Problem::invalid_request(detail.as_deref().unwrap_or(NOT_VALID))
        });
        self.known.extend(names);
        read
    }

    /// Refuses whatever no earlier [`Self::take`] asked for.
    pub(super) fn finish(self) -> Result<(), Problem> {
        if self.left.is_empty() {
            return Ok(());
        }
        let names: Vec<&str> = self
            .known
            .iter()
            .map(String::as_str)
            .filter(|name| Some(*name) != self.filled)
            .collect();
        Err(Problem::invalid_request(&unrecognised(
            Noun::Argument,
            &names,
        )))
    }

    /// Reads all the arguments as `T`, an operation's request body.
    pub(super) fn body<T: DeserializeOwned + ToSchema>(self) -> Result<T, Problem> {
        Ok(self.body_bytes()?.value)
    }

    /// As [`Self::body`], with the bytes an `Idempotency-Key` is held to. Members are
    /// written in the order of their names, so a retry that reorders them is the same
    /// request.
    pub(super) fn body_bytes<T: DeserializeOwned + ToSchema>(
        self,
    ) -> Result<TypedJsonBytes<T>, Problem> {
        let bytes = serde_json::to_vec(&Value::Object(self.left))
            .map_err(|_| Problem::invalid_request(NOT_VALID))?;
        Ok(TypedJsonBytes {
            value: parse_json(&bytes, Noun::Argument, &self.known)?,
            bytes: bytes.into(),
        })
    }

    /// Takes the [`IDEMPOTENCY_KEY`] argument, under the header's rules; `null` is no key.
    pub(super) fn take_key(&mut self) -> Result<Option<IdempotencyKey>, Problem> {
        let invalid = || Problem::invalid_request(KEY_INVALID);
        self.known.push(IDEMPOTENCY_KEY.to_owned());
        match self.left.remove(IDEMPOTENCY_KEY) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(key)) => IdempotencyKey::parse(key.as_bytes())
                .map(Some)
                .ok_or_else(invalid),
            Some(_) => Err(invalid()),
        }
    }

    /// Fills in `name`, which the caller may not send.
    pub(super) fn fill(&mut self, name: &'static str, value: &str) -> Result<(), Problem> {
        if self.left.contains_key(name) {
            return Err(Problem::invalid_request(&format!(
                "the `{name}` argument is not taken here: this tool always uses `{value}`"
            )));
        }
        self.left
            .insert(name.to_owned(), Value::String(value.to_owned()));
        self.filled = Some(name);
        Ok(())
    }

    /// Fills in `name` if it was left out or `null`.
    pub(super) fn set_default(&mut self, name: &str, value: &str) {
        if self.left.get(name).is_none_or(Value::is_null) {
            self.left
                .insert(name.to_owned(), Value::String(value.to_owned()));
        }
    }
}
