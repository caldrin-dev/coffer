//! How a form whose action needs the passkey again carries the check. The page's script first
//! posts the form with [`FIELD`] set to [`ASK`]: its own handler reads it as it would to
//! perform it, and answers a challenge for exactly that, none when it needs none, or the
//! refusal the action itself would meet, which the script shows beside the kept form. The
//! script then posts the form for good with the answer in the same field. Without the script
//! the field is empty, and the service refuses.

use axum::Json;
use axum::response::{IntoResponse as _, Response};
use coffer_domain::identity::Actor;
use serde::Deserialize;
use serde_json::{Value, json};
use webauthn_rs::prelude::{PublicKeyCredential, RequestChallengeResponse};

use crate::auth::{AuthError, CeremonyId, Check, Guarded};
use crate::http::AppState;
use crate::http::pages::PageError;
use crate::http::problem::Problem;

/// What the field holds when the script asks for a challenge.
const ASK: &str = "ask";

/// What a form asks for.
pub(in crate::http::pages) enum Step {
    /// A challenge, or word that none is needed: this is the whole answer.
    Asked(Response),
    /// The action, with the check to hand to its service.
    Act(Check),
}

/// The answer to a challenge, as the script sends it.
#[derive(Deserialize)]
pub(super) struct Answer {
    ceremony: String,
    credential: PublicKeyCredential,
}

impl TryFrom<Answer> for Check {
    type Error = AuthError;

    fn try_from(answer: Answer) -> Result<Self, AuthError> {
        Ok(Self::Answered {
            ceremony: answer.ceremony.parse()?,
            credential: Box::new(answer.credential),
        })
    }
}

/// Reads `field`, the `passkey_check` of a form that would do `what`.
pub(in crate::http::pages) async fn step(
    state: &AppState,
    actor: &Actor,
    what: Guarded,
    field: &str,
) -> Result<Step, PageError> {
    if field.is_empty() {
        return Ok(Step::Act(Check::Missing));
    }
    if field == ASK {
        let begun = state.identity.checks().begin(actor, what).await;
        return Ok(Step::Asked(match begun {
            Ok(begun) => Json(json!({
                "check": begun.map(|(ceremony, options)| challenge(&ceremony, &options)),
            }))
            .into_response(),
            Err(err) => Problem::from(err).into_response(),
        }));
    }
    let answer: Answer = serde_json::from_str(field)
        .map_err(|_| PageError::invalid("the passkey's answer could not be read"))?;
    Ok(Step::Act(answer.try_into()?))
}

/// A challenge as the script reads it.
pub(super) fn challenge(ceremony: &CeremonyId, options: &RequestChallengeResponse) -> Value {
    json!({ "ceremony": ceremony.as_str(), "options": options })
}
