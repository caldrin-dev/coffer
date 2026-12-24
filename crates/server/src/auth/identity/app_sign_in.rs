//! Signing the phone app in: what its request may say, the page that asks for the passkey, and
//! the approval that passkey gives. What the app does with the code is `auth/app_sessions.rs`.
//!
//! Serving the page seals the request into a [`PageSeal`], which the page sends back: a request
//! that didn't come through the page, begin header included, can't start the ceremony. Nothing is
//! stored for a page that was only opened. A seal is spent by the first passkey it is approved
//! with, so a cancelled prompt can be tried again and an approval can't.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::{AppLabel, Username};
use coffer_store::NewAppSession;
use jiff::{SignedDuration, Timestamp};
use secrecy::ExposeSecret as _;
use serde::{Deserialize, Serialize};
use url::Url;
use webauthn_rs::prelude::{PublicKeyCredential, RequestChallengeResponse};

use super::{Identity, member_actor};
use crate::auth::app_sessions::APP_CODE_TTL;
use crate::auth::passkeys::{Ceremony, CeremonyId};
use crate::auth::{AuthError, audit};
use crate::secrets::{ServerKey, mint_nonce};

/// Every address a code may be handed to, matched whole. A request can only name one of these,
/// and naming none means the first.
const RETURN_ADDRESSES: [&str; 1] = ["dev.caldrin.coffer:/signed-in"];

/// How long an opened page may be used.
const PAGE_TTL: SignedDuration = SignedDuration::from_mins(10);

/// How many characters `state` may have.
const STATE_CHARS: std::ops::RangeInclusive<usize> = 22..=64;

const SEAL_CONTEXT: &str = "coffer 2026-12 app sign-in page";

/// What an app asks for when it opens the sign-in page, checked.
#[derive(Clone, PartialEq, Eq)]
pub struct AppRequest {
    /// The SHA-256 of the app's verifier.
    challenge: [u8; 32],
    /// Handed back as it came, for the app to know its own request.
    state: String,
    label: AppLabel,
    return_to: &'static str,
}

impl std::fmt::Debug for AppRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppRequest").finish_non_exhaustive()
    }
}

impl AppRequest {
    /// Reads what the app sent: `challenge` is 32 bytes in 43 base64url characters, `state` 22
    /// to 64 base64url characters, `device` an [`AppLabel`], and `return_to` one of the
    /// compiled-in addresses, exactly, or nothing.
    #[must_use]
    pub fn parse(
        challenge: &str,
        state: &str,
        device: &str,
        return_to: Option<&str>,
    ) -> Option<Self> {
        let challenge = URL_SAFE_NO_PAD.decode(challenge).ok()?.try_into().ok()?;
        let base64url = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
        if !STATE_CHARS.contains(&state.len()) || !state.bytes().all(base64url) {
            return None;
        }
        Some(Self {
            challenge,
            state: state.to_owned(),
            label: AppLabel::parse(device).ok()?,
            return_to: allowed_return(&RETURN_ADDRESSES, return_to)?,
        })
    }

    /// What the app calls itself. Anyone can write it: it proves nothing.
    #[must_use]
    pub fn label(&self) -> &AppLabel {
        &self.label
    }
}

fn allowed_return(allowed: &'static [&'static str], asked: Option<&str>) -> Option<&'static str> {
    match asked {
        None => allowed.first().copied(),
        Some(asked) => allowed.iter().find(|known| **known == asked).copied(),
    }
}

/// Where the page goes with the code: in the query for an app's own scheme, and in the fragment
/// for a web address, which a browser never sends to the web server there.
fn return_url(
    return_to: &'static str,
    code: &str,
    state: &str,
    issuer: &str,
) -> Result<Url, AuthError> {
    let mut url = Url::parse(return_to)
        .map_err(|_| AuthError::Internal("an app's return address is not a URL"))?;
    let answer = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("code", code)
        .append_pair("state", state)
        .append_pair("iss", issuer)
        .finish();
    if matches!(url.scheme(), "https" | "http") {
        url.set_fragment(Some(&answer));
    } else {
        url.set_query(Some(&answer));
    }
    Ok(url)
}

/// A page's request as its seal carries it.
#[derive(Serialize, Deserialize)]
struct Sealed {
    challenge: String,
    state: String,
    device: String,
    return_to: String,
    /// Milliseconds since the epoch.
    expires_at: i64,
    /// Tells two pages for the same request apart.
    nonce: String,
}

/// The pages that were approved, until they would have expired anyway. Only a verified passkey
/// adds one.
#[derive(Default)]
pub(super) struct SpentPages(Mutex<HashMap<String, Timestamp>>);

impl SpentPages {
    /// Marks `page` approved; false if it was already.
    fn spend(&self, page: &OpenPage, now: Timestamp) -> Result<bool, AuthError> {
        let mut spent = self
            .0
            .lock()
            .map_err(|_| AuthError::Internal("spent page table lock poisoned"))?;
        spent.retain(|_, expires_at| *expires_at > now);
        Ok(page.expires_at > now && spent.insert(page.nonce.clone(), page.expires_at).is_none())
    }

    fn contains(&self, page: &OpenPage) -> Result<bool, AuthError> {
        let spent = self
            .0
            .lock()
            .map_err(|_| AuthError::Internal("spent page table lock poisoned"))?;
        Ok(spent.contains_key(&page.nonce))
    }
}

/// A page coffer served, read back from its seal.
pub(crate) struct OpenPage {
    request: AppRequest,
    expires_at: Timestamp,
    nonce: String,
}

fn seal_tag(key: &ServerKey, sealed: &str) -> blake3::Hash {
    blake3::keyed_hash(&key.derived(SEAL_CONTEXT), sealed.as_bytes())
}

fn seal(key: &ServerKey, request: &AppRequest, now: Timestamp) -> Result<String, AuthError> {
    let expires_at = now
        .checked_add(PAGE_TTL)
        .map_err(|_| AuthError::Internal("page expiry out of range"))?;
    let sealed = Sealed {
        challenge: URL_SAFE_NO_PAD.encode(request.challenge),
        state: request.state.clone(),
        device: request.label.as_str().to_owned(),
        return_to: request.return_to.to_owned(),
        expires_at: expires_at.as_millisecond(),
        nonce: mint_nonce(),
    };
    let text = serde_json::to_vec(&sealed)
        .map_err(|_| AuthError::Internal("a sign-in page could not be sealed"))?;
    let text = URL_SAFE_NO_PAD.encode(text);
    let tag = URL_SAFE_NO_PAD.encode(seal_tag(key, &text).as_bytes());
    Ok(format!("{text}.{tag}"))
}

/// The page behind `presented`, if this server sealed it and it hasn't expired.
fn unseal(key: &ServerKey, presented: &str, now: Timestamp) -> Option<OpenPage> {
    let (text, tag) = presented.split_once('.')?;
    let tag: [u8; 32] = URL_SAFE_NO_PAD.decode(tag).ok()?.try_into().ok()?;
    // `blake3::Hash` compares in constant time.
    if seal_tag(key, text) != blake3::Hash::from_bytes(tag) {
        return None;
    }
    let sealed: Sealed = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text).ok()?).ok()?;
    let expires_at = Timestamp::from_millisecond(sealed.expires_at).ok()?;
    let request = AppRequest::parse(
        &sealed.challenge,
        &sealed.state,
        &sealed.device,
        Some(&sealed.return_to),
    )?;
    (expires_at > now).then_some(OpenPage {
        request,
        expires_at,
        nonce: sealed.nonce,
    })
}

impl Identity {
    /// The one-use value that ties a sign-in page to the `request` it was opened with. The page
    /// is served only to a request that carries the app's begin header, so holding one proves
    /// that header came.
    ///
    /// # Errors
    ///
    /// [`AuthError::Internal`] only.
    pub fn open_app_page(&self, request: &AppRequest) -> Result<String, AuthError> {
        seal(&self.key, request, self.clock.now())
    }

    /// Starts asking `username`'s passkey to approve the app that opened `page`.
    ///
    /// # Errors
    ///
    /// [`AuthError::CeremonyExpired`] for a page that expired, was approved already or isn't
    /// coffer's; otherwise as [`Identity::begin_login`].
    pub async fn begin_app_sign_in(
        &self,
        page: &str,
        username: &Username,
    ) -> Result<(CeremonyId, RequestChallengeResponse), AuthError> {
        let now = self.clock.now();
        let page = unseal(&self.key, page, now).ok_or(AuthError::CeremonyExpired)?;
        if self.spent_pages.contains(&page)? {
            return Err(AuthError::CeremonyExpired);
        }
        let asked = self.ask_member(username).await?;
        let ceremony = Ceremony::AppSignIn {
            member: asked.member,
            passkeys: asked.passkeys,
            page: Box::new(page),
            state: Box::new(asked.state),
        };
        Ok((self.passkeys.insert(ceremony, now)?, asked.options))
    }

    /// Verifies the passkey that approves an app and, in one transaction, stores the
    /// credential's new state and a session that waits for its code, and audits
    /// `app_session.approve`. Returns where the page goes next, the code in it. It starts no
    /// browser session.
    ///
    /// # Errors
    ///
    /// Those of [`Identity::finish_login`], and [`AuthError::CeremonyExpired`] for a page that
    /// expired or was approved meanwhile.
    pub async fn finish_app_sign_in(
        &self,
        ceremony: CeremonyId,
        cred: PublicKeyCredential,
    ) -> Result<Url, AuthError> {
        let now = self.clock.now();
        let Ceremony::AppSignIn {
            member,
            page,
            state,
            ..
        } = self.passkeys.take(&ceremony, now)?
        else {
            return Err(AuthError::CeremonyExpired);
        };
        let proven = self.verify_member(member, &state, &cred).await?;
        if !self.spent_pages.spend(&page, now)? {
            return Err(AuthError::CeremonyExpired);
        }
        let AppRequest {
            challenge,
            state,
            label,
            return_to,
        } = page.request;
        let waits_until = now
            .checked_add(APP_CODE_TTL)
            .map_err(|_| AuthError::Internal("app code expiry out of range"))?;

        let mut tx = self.store.begin_ceremony().await?;
        proven.record(&mut tx, now).await?;
        let session = tx
            .insert_app_session(NewAppSession {
                member,
                label: label.clone(),
                created_at: now,
                waits_until,
            })
            .await?;
        audit(
            &mut tx,
            now,
            &member_actor(member),
            "app_session.approve",
            "app_session",
            session,
            AuditChanges::new()
                .set("label", label.as_str())
                .set("passkey", proven.passkey),
        )
        .await?;
        tx.commit().await?;

        let code = self
            .apps
            .issue_code(session, member, challenge, now, waits_until)?;
        let issuer = self.config.public_url.origin().ascii_serialization();
        return_url(return_to, code.expose_secret(), &state, &issuer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const STATE: &str = "abcdefghijklmnopqrstuv";

    fn request() -> AppRequest {
        AppRequest::parse(CHALLENGE, STATE, "Ada's phone", None).unwrap()
    }

    fn key(dir: &tempfile::TempDir, name: &str) -> ServerKey {
        ServerKey::load_or_create(&dir.path().join(name)).unwrap()
    }

    #[test]
    fn only_a_whole_address_of_the_list_is_allowed() {
        const ALLOWED: &[&str] = &["dev.example.app:/in", "https://app.example/in"];
        assert_eq!(allowed_return(ALLOWED, None), Some(ALLOWED[0]));
        assert_eq!(allowed_return(ALLOWED, Some(ALLOWED[1])), Some(ALLOWED[1]));
        for near in [
            "",
            "dev.example.app:/",
            "dev.example.app:/in/",
            "DEV.example.app:/in",
            "dev.example.app:/in?x=1",
            "https://app.example/in#x",
            "https://app.example/in/..",
            "https://app.example.evil/in",
            "http://app.example/in",
        ] {
            assert_eq!(allowed_return(ALLOWED, Some(near)), None, "{near}");
        }
    }

    #[test]
    fn a_web_address_gets_the_code_where_its_server_never_sees_it() {
        let web = return_url("https://app.example/in", "c-_0", "s", "https://a.example:8").unwrap();
        assert_eq!(web.query(), None);
        assert_eq!(
            web.fragment(),
            Some("code=c-_0&state=s&iss=https%3A%2F%2Fa.example%3A8")
        );

        let app = return_url("dev.example.app:/in", "c", "s", "https://a.example").unwrap();
        assert_eq!(
            app.as_str(),
            "dev.example.app:/in?code=c&state=s&iss=https%3A%2F%2Fa.example"
        );
    }

    #[test]
    fn every_address_of_the_list_is_a_url_that_survives_its_answer() {
        for address in RETURN_ADDRESSES {
            let url = return_url(address, "c", "s", "https://a.example").unwrap();
            let after = url.as_str().strip_prefix(address).unwrap();
            assert!(after.starts_with(['?', '#']), "{address}");
        }
    }

    #[test]
    fn a_seal_holds_for_its_request_its_time_and_its_server() {
        let dir = tempfile::tempdir().unwrap();
        let (mine, other) = (key(&dir, "mine"), key(&dir, "other"));
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let sealed = seal(&mine, &request(), now).unwrap();

        assert_eq!(unseal(&mine, &sealed, now).unwrap().request, request());
        assert!(unseal(&other, &sealed, now).is_none(), "another server");
        assert!(
            unseal(&mine, &sealed, now + PAGE_TTL).is_none(),
            "once its time is over"
        );
        let (text, tag) = sealed.split_once('.').unwrap();
        let read = String::from_utf8(URL_SAFE_NO_PAD.decode(text).unwrap()).unwrap();
        let forged = URL_SAFE_NO_PAD.encode(read.replace("Ada's phone", "Eve's phone"));
        for (case, bad) in [
            ("another label", format!("{forged}.{tag}")),
            ("no tag", text.to_owned()),
            ("an empty tag", format!("{text}.")),
            ("nothing", String::new()),
        ] {
            assert!(unseal(&mine, &bad, now).is_none(), "{case}");
        }
    }

    #[test]
    fn a_page_is_spent_once() {
        let dir = tempfile::tempdir().unwrap();
        let key = key(&dir, "k");
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        let open = || unseal(&key, &seal(&key, &request(), now).unwrap(), now).unwrap();
        let (first, second) = (open(), open());
        let spent = SpentPages::default();

        assert!(spent.spend(&first, now).unwrap());
        assert!(!spent.spend(&first, now).unwrap());
        assert!(spent.contains(&first).unwrap());
        assert!(
            spent.spend(&second, now).unwrap(),
            "another page for the same request is its own"
        );
        assert!(!spent.spend(&open(), now + PAGE_TTL).unwrap(), "too late");
    }
}
