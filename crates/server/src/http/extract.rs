//! Request authentication: bearer tokens for API routes, the session cookie
//! for page routes. The two never mix: an API route accepts only a bearer
//! token and a page route only the cookie.
//!
//! A credential is checked once a request. Where a route takes places, `super::places` checks
//! it and hands on what it found, `CheckedToken` or `CheckedSession`; the extractors here
//! check it themselves only where it didn't.

use axum::extract::FromRequestParts;
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method};
use coffer_domain::identity::Actor;

use super::AppState;
use super::api::TagSlot;
use super::problem::Problem;
use crate::auth::COOKIE_NAME;
use crate::household_state::Moment;
use crate::secrets::is_app_token;

/// The member behind an `Authorization: Bearer coffer_…` header.
#[derive(Debug, Clone, Copy)]
pub struct ApiActor(pub Actor);

/// The member behind the session cookie.
#[derive(Debug, Clone, Copy)]
pub struct PageActor(pub Actor);

/// What checking the request's bearer token found, among its extensions.
#[derive(Debug, Clone)]
pub(super) struct CheckedToken(pub Result<Actor, Problem>);

/// What checking the request's session cookie found, among its extensions and its answer's.
#[derive(Debug, Clone)]
pub(super) struct CheckedSession(pub Result<Actor, Problem>);

impl FromRequestParts<AppState> for ApiActor {
    type Rejection = Problem;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let actor = if let Some(CheckedToken(checked)) = parts.extensions.get() {
            checked.clone()
        } else {
            if let Some(before) = state_before(&parts.method, &parts.headers, state).await {
                parts.extensions.insert(before);
            }
            token_actor(&parts.headers, state).await
        }?;
        let slot = parts.extensions.get::<TagSlot>();
        if let (Some(slot), Some(StateBefore(moment))) = (slot, parts.extensions.get()) {
            slot.fill(&state.household_state, &actor, moment.clone());
        }
        Ok(Self(actor))
    }
}

/// The household's state from before the request's token was looked up, among its extensions.
#[derive(Debug, Clone)]
pub(super) struct StateBefore(Moment);

/// The household's state now, for the phone app's `GET` or `HEAD`: whoever looks the token up
/// asks for it first. An answer made with a role that changes meanwhile, or that waited for its
/// places, must not get the state from after the change.
pub(super) async fn state_before(
    method: &Method,
    headers: &HeaderMap,
    state: &AppState,
) -> Option<StateBefore> {
    if !matches!(*method, Method::GET | Method::HEAD) || !from_the_app(headers) {
        return None;
    }
    let moment = state.household_state.moment().await;
    let moment = moment.inspect_err(|error| {
        tracing::warn!(error = ?error, "an answer goes without its state");
    });
    moment.ok().map(StateBefore)
}

/// Whether a request with `headers` comes from the phone app, by how its token is written: a
/// token that ended or was never given counts too.
pub(super) fn from_the_app(headers: &HeaderMap) -> bool {
    bearer_token(headers).is_some_and(is_app_token)
}

impl FromRequestParts<AppState> for PageActor {
    type Rejection = Problem;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        match parts.extensions.get::<CheckedSession>() {
            Some(CheckedSession(checked)) => checked.clone(),
            None => session_actor(&parts.headers, state).await,
        }
        .map(Self)
    }
}

/// Checks the bearer token of `headers`.
pub(super) async fn token_actor(headers: &HeaderMap, state: &AppState) -> Result<Actor, Problem> {
    let token = bearer_token(headers).ok_or_else(Problem::unauthenticated)?;
    let resolved = if is_app_token(token) {
        state.identity.apps().resolve(token).await
    } else {
        state.agent_tokens.resolve(token).await
    };
    resolved.map_err(Problem::from)
}

/// Checks the session cookie of `headers`.
pub(super) async fn session_actor(headers: &HeaderMap, state: &AppState) -> Result<Actor, Problem> {
    let cookie = session_cookie_value(headers).ok_or_else(Problem::unauthenticated)?;
    state.sessions.resolve(cookie).await.map_err(Problem::from)
}

/// The token of a well-formed `Authorization: Bearer <token>` header.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty() && !token.contains(' '))
        .then_some(token)
}

/// The value of the session cookie, if any `Cookie` header carries it.
pub(crate) fn session_cookie_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|header| header.split(';'))
        .find_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == COOKIE_NAME && !value.is_empty()).then_some(value)
        })
}
