//! A browser for the test server: the real router and one cookie jar.

#![expect(
    clippy::expect_used,
    reason = "test harness: a setup step that fails must abort the test that called it"
)]

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::{BodyExt as _, Full};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use url::Url;
use webauthn_rs::prelude::{CreationChallengeResponse, RequestChallengeResponse};

use super::{SoftAuthenticator, TEST_PUBLIC_URL, TestServer, link_token};
use crate::http::router;

/// A response, read to the end.
#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// The body as text; invalid UTF-8 is replaced.
    pub body: String,
    /// The body as received.
    pub bytes: Vec<u8>,
}

impl Reply {
    /// The body parsed as JSON.
    ///
    /// # Panics
    ///
    /// If the body is not JSON.
    #[must_use]
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("JSON body")
    }

    /// The value of a response header, or empty if it is missing or not text.
    #[must_use]
    pub fn header(&self, name: header::HeaderName) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }

    /// The value of the hidden anti-forgery field.
    #[must_use]
    pub fn csrf(&self) -> String {
        self.between("name=\"csrf\" value=\"", "\"")
    }

    /// The text between the first `start` after which `end` follows.
    ///
    /// # Panics
    ///
    /// If `start` or `end` is not in the body.
    #[must_use]
    pub fn between(&self, start: &str, end: &str) -> String {
        let from = self
            .body
            .find(start)
            .expect("the start marker is in the page")
            + start.len();
        let len = self.body[from..].find(end).expect("terminator");
        self.body[from..from + len].to_owned()
    }
}

/// A request body that arrives slowly: its text, then `meanwhile` runs, then it ends. What
/// `meanwhile` does comes after the request's credential was read and before its handler runs.
pub fn held_body(text: String, meanwhile: impl Future<Output = ()> + Send + 'static) -> Body {
    Body::new(Full::new(Bytes::from(text)).with_trailers(async move {
        meanwhile.await;
        None
    }))
}

/// A browser: the router and one cookie jar.
pub struct Browser {
    router: Router,
    /// The session cookie value the jar holds, if any.
    pub cookie: Option<String>,
    /// The authenticator that answers when a page asks for the passkey again: the one last
    /// enrolled or signed in with here.
    pub passkey: Option<SoftAuthenticator>,
}

impl Browser {
    /// A browser with an empty cookie jar, talking to `server`.
    #[must_use]
    pub fn new(server: &TestServer) -> Self {
        Self {
            router: router(server.app_state()),
            cookie: None,
            passkey: None,
        }
    }

    /// Sends `request` and reads the whole response. A `coffer_session` cookie the response sets (or clears) replaces the jar's.
    ///
    /// # Panics
    ///
    /// If the router fails or the body cannot be read.
    pub async fn send(&mut self, request: Request<Body>) -> Reply {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("response");
        let (parts, body) = response.into_parts();
        let body = body.collect().await.expect("body").to_bytes();
        for value in parts.headers.get_all(header::SET_COOKIE) {
            let value = value.to_str().expect("ASCII cookie");
            if let Some(rest) = value.strip_prefix("coffer_session=") {
                let token = rest.split(';').next().unwrap_or_default();
                self.cookie = (!token.is_empty()).then(|| token.to_owned());
            }
        }
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: String::from_utf8_lossy(&body).into_owned(),
            bytes: body.to_vec(),
        }
    }

    /// A request builder for `method path` carrying the jar's cookie.
    #[must_use]
    pub fn builder(&self, method: Method, path: &str) -> axum::http::request::Builder {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(cookie) = &self.cookie {
            builder = builder.header(header::COOKIE, format!("coffer_session={cookie}"));
        }
        builder
    }

    /// `GET path`.
    ///
    /// # Panics
    ///
    /// If the request cannot be built or sent.
    pub async fn get(&mut self, path: &str) -> Reply {
        let request = self
            .builder(Method::GET, path)
            .body(Body::empty())
            .expect("request");
        self.send(request).await
    }

    /// Posts a form from the public origin.
    ///
    /// The `Origin` header is set by hand. A real browser sends it on a form
    /// POST only because pages carry `Referrer-Policy: same-origin`; under
    /// `no-referrer` it would send `Origin: null` and the origin rule would
    /// refuse the form.
    ///
    /// # Panics
    ///
    /// If the request cannot be built or sent.
    pub async fn post_form(&mut self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        // As the pages' script does when it asks for a challenge.
        let asking = fields.contains(&("passkey_check", "ask"));
        let accept = if asking { "application/json" } else { "*/*" };
        let request = self
            .builder(Method::POST, path)
            .header(header::ACCEPT, accept)
            .header(header::ORIGIN, TEST_PUBLIC_URL)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .expect("request");
        self.send(request).await
    }

    /// Posts a form claiming to come from `origin`.
    ///
    /// # Panics
    ///
    /// If the request cannot be built or sent.
    pub async fn post_form_from(
        &mut self,
        path: &str,
        origin: &str,
        fields: &[(&str, &str)],
    ) -> Reply {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let request = self
            .builder(Method::POST, path)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .expect("request");
        self.send(request).await
    }

    /// Posts JSON with an optional `Origin` and anti-forgery header.
    ///
    /// # Panics
    ///
    /// If the request cannot be built or sent.
    pub async fn post_json_with(
        &mut self,
        path: &str,
        origin: Option<&str>,
        csrf: Option<&str>,
        body: &Value,
    ) -> Reply {
        let mut builder = self
            .builder(Method::POST, path)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        if let Some(csrf) = csrf {
            builder = builder.header("X-CSRF-Token", csrf);
        }
        let request = builder.body(Body::from(body.to_string())).expect("request");
        self.send(request).await
    }

    /// Posts JSON from the public origin.
    ///
    /// # Panics
    ///
    /// If the request cannot be built or sent.
    pub async fn post_json(&mut self, path: &str, body: &Value) -> Reply {
        self.post_json_with(path, Some(TEST_PUBLIC_URL), None, body)
            .await
    }

    /// Redeems an invite or setup link with `auth`: begin, register, finish.
    ///
    /// # Panics
    ///
    /// If the begin step fails or its options cannot be read.
    pub async fn enroll(
        &mut self,
        auth: &mut SoftAuthenticator,
        link: &Url,
        username: &str,
        display_name: &str,
    ) -> Reply {
        self.passkey = Some(auth.clone());
        let begun = self
            .post_json(
                "/auth/enroll/begin",
                &json!({
                    "token": link_token(link),
                    "username": username,
                    "display_name": display_name,
                }),
            )
            .await;
        assert_eq!(begun.status, StatusCode::OK, "`begun` status");
        let begun = begun.json();
        let options: CreationChallengeResponse =
            serde_json::from_value(begun["options"].clone()).expect("options");
        let credential = auth.register(options).expect("register");
        self.post_json(
            "/auth/enroll/finish",
            &json!({
                "ceremony": begun["ceremony"],
                "label": "soft passkey",
                "credential": credential,
            }),
        )
        .await
    }

    /// Submits a form as the pages' script does one that may need the passkey again: asks for
    /// a challenge, has [`Browser::passkey`] answer it, and posts the form with the answer.
    /// Without a challenge, the form is posted as it is.
    ///
    /// # Panics
    ///
    /// If a challenge comes and the browser has no passkey to answer it.
    pub async fn submit(&mut self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let guarded = ["/role", "/reenroll", "/remove", "/grants", "/areas"]
            .iter()
            .any(|end| path.ends_with(end))
            || ["/account/tokens", "/admin/invites"].contains(&path);
        if !guarded {
            return self.post_form(path, fields).await;
        }
        let Some(answer) = self.answer_for(path, fields).await else {
            return self.post_form(path, fields).await;
        };
        let mut sent = fields.to_vec();
        sent.push(("passkey_check", &answer));
        self.post_form(path, &sent).await
    }

    /// Submits `fields`, given without an anti-forgery token, to a form that needs the passkey
    /// again, with a good check each time: once without the token and once with a forged one.
    /// Only the token can be what refuses them.
    ///
    /// # Panics
    ///
    /// If either is answered with anything but the refusal of the token, or no challenge comes.
    pub async fn assert_needs_csrf(&mut self, path: &str, fields: &[(&str, &str)]) {
        let csrf = self.get("/account").await.csrf();
        for forged in [None, Some("AAAA")] {
            let mut asking = fields.to_vec();
            asking.push(("csrf", &csrf));
            let answer = self.answer_for(path, &asking).await.expect("a challenge");
            let mut sent = fields.to_vec();
            sent.push(("passkey_check", &answer));
            sent.extend(forged.map(|csrf| ("csrf", csrf)));
            let refused = self.post_form(path, &sent).await;
            // The path holds ids; its last part says which form.
            let form = path.rsplit('/').next().unwrap_or_default();
            assert_eq!(refused.status, StatusCode::FORBIDDEN, "{form}: {forged:?}");
            let token_refused = refused.body.contains("the request could not be verified");
            assert!(token_refused, "{form}: {forged:?}: refused for its token");
        }
    }

    /// The answer of [`Browser::passkey`] to a challenge for submitting `fields` to `path`, as
    /// the form's `passkey_check` field takes it, or `None` when no challenge comes.
    ///
    /// # Panics
    ///
    /// If a challenge comes and the browser has no passkey to answer it.
    pub async fn answer_for(&mut self, path: &str, fields: &[(&str, &str)]) -> Option<String> {
        let mut asking = fields.to_vec();
        asking.push(("passkey_check", "ask"));
        let asked = self.post_form(path, &asking).await;
        let asked: Value = serde_json::from_str(&asked.body).ok()?;
        let check = asked.get("check").filter(|check| !check.is_null())?;
        Some(self.answer(check).to_string())
    }

    /// The answer of [`Browser::passkey`] to `check`, a challenge as the server sends it.
    ///
    /// # Panics
    ///
    /// If the browser has no passkey or the challenge cannot be read.
    pub fn answer(&mut self, check: &Value) -> Value {
        let options: RequestChallengeResponse =
            serde_json::from_value(check["options"].clone()).expect("options");
        let credential = self.passkey.as_mut().expect("a passkey").sign(options);
        json!({ "ceremony": check["ceremony"], "credential": credential })
    }

    /// Adds the passkey `new` holds to the signed-in member, named `label`, answering the
    /// challenge with [`Browser::passkey`].
    ///
    /// # Panics
    ///
    /// If the begin step fails or its options cannot be read.
    pub async fn add_passkey(&mut self, new: &mut SoftAuthenticator, label: &str) -> Reply {
        let csrf = self.get("/account").await.csrf();
        let origin = Some(TEST_PUBLIC_URL);
        let begun = self
            .post_json_with(
                "/auth/passkeys/begin",
                origin,
                Some(&csrf),
                &json!({ "label": label }),
            )
            .await;
        assert_eq!(begun.status, StatusCode::OK, "`begun` status");
        let begun = begun.json();
        let check = self.answer(&begun["check"]);
        let options: CreationChallengeResponse =
            serde_json::from_value(begun["options"].clone()).expect("options");
        let credential = new.register(options).expect("register");
        self.post_json_with(
            "/auth/passkeys/finish",
            origin,
            Some(&csrf),
            &json!({
                "ceremony": begun["ceremony"],
                "label": label,
                "credential": credential,
                "check": check,
            }),
        )
        .await
    }

    /// Signs in as `username` with `auth`: begin, sign, finish.
    ///
    /// # Panics
    ///
    /// If the begin step fails or its options cannot be read.
    pub async fn login(&mut self, auth: &mut SoftAuthenticator, username: &str) -> Reply {
        self.passkey = Some(auth.clone());
        let begun = self
            .post_json("/auth/login/begin", &json!({ "username": username }))
            .await;
        assert_eq!(begun.status, StatusCode::OK, "`begun` status");
        let begun = begun.json();
        let options: RequestChallengeResponse =
            serde_json::from_value(begun["options"].clone()).expect("options");
        let credential = auth.sign(options);
        self.post_json(
            "/auth/login/finish",
            &json!({ "ceremony": begun["ceremony"], "credential": credential }),
        )
        .await
    }
}

/// A server whose admin "alice" is enrolled and signed in over HTTP.
///
/// # Panics
///
/// If the server cannot be set up or the enrollment fails.
pub async fn with_admin() -> (TestServer, Browser, SoftAuthenticator) {
    let server = TestServer::new().await;
    let link = server
        .identity
        .bootstrap_link()
        .await
        .expect("bootstrap link")
        .expect("a fresh server needs a first admin");
    let mut browser = Browser::new(&server);
    let mut auth = server.authenticator();
    let done = browser.enroll(&mut auth, &link, "alice", "Alice").await;
    assert_eq!(done.status, StatusCode::OK, "`done` status");
    (server, browser, auth)
}
