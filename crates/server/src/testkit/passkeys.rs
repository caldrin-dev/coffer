//! Software passkeys that drive identity ceremonies without HTTP.

use std::sync::{Arc, Mutex};

use coffer_domain::identity::{DisplayName, TokenName, Username};
use coffer_domain::ids::MemberId;
use url::Url;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_authenticator_rs::error::WebauthnCError;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse,
};

use super::TEST_PUBLIC_URL;
use crate::auth::Identity;
use crate::secrets::SecretToken;

/// The token at the end of a setup, invite or re-enroll link.
///
/// # Panics
///
/// If the link has no path segment.
#[must_use]
pub fn link_token(link: &Url) -> String {
    link.path_segments()
        .and_then(|mut segments| segments.next_back())
        .expect("link ends with a token")
        .to_owned()
}

fn origin() -> Url {
    Url::parse(TEST_PUBLIC_URL).expect("valid test origin")
}

/// A software authenticator bound to a test server's identity service. A clone is the same
/// device: what one registers, the other can sign with.
#[derive(Clone)]
pub struct SoftAuthenticator {
    inner: Arc<Mutex<WebauthnAuthenticator<SoftPasskey>>>,
    identity: Arc<Identity>,
}

impl SoftAuthenticator {
    pub(super) fn new(identity: Arc<Identity>, verifies_user: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WebauthnAuthenticator::new(SoftPasskey::new(
                verifies_user,
            )))),
            identity,
        }
    }

    /// Answers registration `options` as a browser would.
    ///
    /// # Errors
    ///
    /// When the authenticator declines (for example, it cannot verify the
    /// user, or it already holds an excluded credential).
    ///
    /// # Panics
    ///
    /// If another use of the device panicked.
    pub fn register(
        &mut self,
        options: CreationChallengeResponse,
    ) -> Result<RegisterPublicKeyCredential, WebauthnCError> {
        self.inner
            .lock()
            .expect("the device is usable")
            .do_registration(origin(), options)
    }

    /// Signs authentication `options` as a browser would.
    ///
    /// # Panics
    ///
    /// If the authenticator holds none of the allowed credentials.
    pub fn sign(&mut self, options: RequestChallengeResponse) -> PublicKeyCredential {
        self.inner
            .lock()
            .expect("the device is usable")
            .do_authentication(origin(), options)
            .expect("soft passkey assertion")
    }

    /// Redeems `link` with this authenticator: begin, register, finish.
    /// `username` and `display_name` are ignored for re-enroll links.
    ///
    /// # Panics
    ///
    /// If any step fails.
    pub async fn enroll(&mut self, link: &Url, username: &str, display_name: &str) -> MemberId {
        let (ceremony, options) = self
            .identity
            .begin_enrollment(
                &link_token(link),
                Some(Username::parse(username).expect("valid username")),
                Some(DisplayName::parse(display_name).expect("valid display name")),
            )
            .await
            .expect("begin enrollment");
        let credential = self.register(options).expect("soft passkey registration");
        self.identity
            .finish_enrollment(
                ceremony,
                TokenName::parse("soft passkey").expect("valid label"),
                credential,
            )
            .await
            .expect("finish enrollment")
            .member
    }

    /// Signs in as `username`: begin, sign, finish.
    ///
    /// # Panics
    ///
    /// If any step fails.
    pub async fn login(&mut self, username: &str) -> MemberId {
        self.login_with_session(username).await.0
    }

    /// Signs in as `username`: returns the member and the cookie value of the
    /// session that started.
    ///
    /// # Panics
    ///
    /// If any step fails.
    pub async fn login_with_session(&mut self, username: &str) -> (MemberId, SecretToken) {
        let (ceremony, options) = self
            .identity
            .begin_login(&Username::parse(username).expect("valid username"))
            .await
            .expect("begin login");
        let credential = self.sign(options);
        let signed_in = self
            .identity
            .finish_login(ceremony, credential)
            .await
            .expect("finish login");
        (signed_in.member, signed_in.cookie)
    }
}
