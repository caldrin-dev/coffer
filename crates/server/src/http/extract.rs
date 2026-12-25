//! Request authentication: bearer tokens for API routes, the session cookie
//! for page routes. The two never mix: an API route accepts only a bearer
//! token and a page route only the cookie.
//!
//! A credential is checked once a request. Where a route takes places, [`super::places`] checks
//! it and hands on what it found, [`CheckedToken`] or [`CheckedSession`]; the extractors here
//! check it themselves only where it didn't.

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::request::Parts;
use coffer_domain::identity::Actor;

use super::AppState;
use super::problem::Problem;
use crate::auth::COOKIE_NAME;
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
        match parts.extensions.get::<CheckedToken>() {
            Some(CheckedToken(checked)) => checked.clone(),
            None => token_actor(&parts.headers, state).await,
        }
        .map(Self)
    }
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
