//! The phone app signing in: coffer's own page in a browser, approved by a passkey.

use axum::body::Body;
use axum::http::Method;
use secrecy::ExposeSecret as _;
use serde_json::json;
use url::Url;

use super::browser::Browser;
use super::{SoftAuthenticator, TestServer};

/// The verifier of every code [`app_code`] gives, as RFC 7636 has it.
pub const APP_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
/// The base64url SHA-256 of [`APP_VERIFIER`].
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

/// The code the sign-in page hands the app once the passkey `auth` of `username` approved it.
///
/// # Panics
///
/// If the sign-in is refused.
pub async fn app_code(server: &TestServer, auth: &mut SoftAuthenticator, username: &str) -> String {
    let mut sheet = Browser::new(server);
    let state = "s".repeat(43);
    let address = format!("/app/sign-in?challenge={CHALLENGE}&state={state}&device=Phone");
    let opening = sheet
        .builder(Method::GET, &address)
        .header("X-Coffer-App", "1")
        .body(Body::empty())
        .expect("request");
    let page = sheet
        .send(opening)
        .await
        .between("data-app-page=\"", "\"");
    let who = json!({"page": page, "username": username});
    let begun = sheet.post_json("/auth/app/begin", &who).await.json();
    let options = serde_json::from_value(begun["options"].clone()).expect("a challenge");
    let answer = json!({"ceremony": begun["ceremony"], "credential": auth.sign(options)});
    let finished = sheet.post_json("/auth/app/finish", &answer).await.json();
    let redirect = finished["redirect"].as_str().expect("an address");
    let back = Url::parse(redirect).expect("an address");
    let code = back.query_pairs().find(|(name, _)| name == "code");
    code.expect("a code").1.into_owned()
}

/// The token of the app once `username` signed in to it with the passkey `auth`.
///
/// # Panics
///
/// If the sign-in is refused.
pub async fn app_token(
    server: &TestServer,
    auth: &mut SoftAuthenticator,
    username: &str,
) -> String {
    let code = app_code(server, auth, username).await;
    let apps = server.identity.apps();
    let signed_in = apps.exchange(&code, APP_VERIFIER).await;
    let signed_in = signed_in.expect("the app signs in");
    signed_in.token.expose_secret().to_owned()
}
