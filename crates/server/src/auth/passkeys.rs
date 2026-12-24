//! `WebAuthn` relying party and in-memory ceremony storage.
//!
//! webauthn-rs picks its own random challenge and returns a state object
//! that must be kept server-side until the authenticator answers. `begin`
//! stores that state, together with what the ceremony is bound to (invite,
//! member), under a random ceremony id for 120 s; `finish` removes it (a
//! ceremony is single use, whether it then succeeds or fails) and verifies
//! the response against it. Ceremonies live in memory only.
//!
//! What can be begun without a credential, a sign-in, is kept apart in
//! `sign_ins`: many, with no share for a username, since a stranger could use
//! up a member's. The other kinds each have a budget of their own here, which
//! no flood of sign-ins touches. A session has at most [`MAX_PER_SESSION`]
//! checks and as many added passkeys. The oldest is dropped for a new one, so a
//! session only ever loses its own: a stolen one can't keep the member from
//! passing a check in another. User verification is required for registration
//! and authentication.

mod sign_ins;

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use coffer_domain::identity::{DisplayName, Role, Username};
use coffer_domain::ids::{InviteId, MemberId, PasskeyId, SessionId};
use jiff::{SignedDuration, Timestamp};
use url::Url;
use webauthn_rs::prelude::{
    AuthenticationResult, CreationChallengeResponse, CredentialID, Passkey, PasskeyAuthentication,
    PasskeyRegistration, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse, Webauthn, WebauthnBuilder, WebauthnError,
};

use super::AuthError;
use super::checks::Guarded;
use sign_ins::SignIns;

/// How long a begun ceremony may be finished.
pub const CEREMONY_TTL: SignedDuration = SignedDuration::from_secs(120);

/// Passkey checks kept at once.
const MAX_CHECKS: usize = 64;

/// Passkey checks kept at once for one session, and add-passkey ceremonies,
/// each on its own; a new one evicts that session's oldest of the same kind.
/// Far below what is kept for everybody, so no session can use that up.
pub const MAX_PER_SESSION: usize = 4;

/// Answered checks remembered, to tell a replay from an expiry in the log.
const MAX_SPENT: usize = 64;

/// Enrollment ceremonies kept at once.
const MAX_ENROLLMENTS: usize = 32;

/// Add-passkey ceremonies kept at once.
const MAX_ADD_PASSKEYS: usize = 32;

/// Random bytes in a ceremony id.
const CEREMONY_ID_BYTES: usize = 32;

/// Relying party name shown by authenticators.
const RP_NAME: &str = "coffer";

/// Identifies a ceremony in progress. 256 random bits, base64url; it is a
/// bearer handle for the ceremony, so `Debug` does not print it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CeremonyId(String);

impl CeremonyId {
    fn random() -> Result<Self, AuthError> {
        let mut bytes = [0_u8; CEREMONY_ID_BYTES];
        getrandom::fill(&mut bytes)
            .map_err(|_| AuthError::Internal("operating system random source failed"))?;
        Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    /// The id as sent to the browser.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CeremonyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CeremonyId(<redacted>)")
    }
}

impl fmt::Display for CeremonyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CeremonyId {
    type Err = AuthError;

    /// Accepts only the form [`CeremonyId`] produces; anything else is a
    /// ceremony that cannot exist.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match URL_SAFE_NO_PAD.decode(s) {
            Ok(bytes) if bytes.len() == CEREMONY_ID_BYTES => Ok(Self(s.to_owned())),
            _ => Err(AuthError::CeremonyExpired),
        }
    }
}

/// Who an enrollment ceremony registers a passkey for.
pub(crate) enum EnrollTarget {
    /// A member created when the ceremony finishes. `member` is chosen at
    /// `begin` because it is the `WebAuthn` user handle.
    New {
        member: MemberId,
        username: Username,
        display_name: DisplayName,
        role: Role,
        bootstrap: bool,
    },
    /// An existing member being re-enrolled.
    Existing(MemberId),
}

/// What a ceremony is bound to, fixed when it begins.
pub(crate) enum Ceremony {
    Enrollment {
        invite: InviteId,
        token_hash: [u8; 32],
        invite_expires_at: Timestamp,
        target: EnrollTarget,
        state: Box<PasskeyRegistration>,
    },
    AddPasskey {
        member: MemberId,
        session: SessionId,
        state: Box<PasskeyRegistration>,
    },
    Login {
        member: MemberId,
        /// How many passkeys may answer, all held in `state`.
        passkeys: usize,
        state: Box<PasskeyAuthentication>,
    },
    /// A signed-in member's passkey asked for again, for one action.
    Check {
        member: MemberId,
        session: SessionId,
        what: Box<Guarded>,
        /// The credentials that may answer.
        passkeys: Vec<(CredentialID, PasskeyId)>,
        state: Box<PasskeyAuthentication>,
    },
    /// A member's passkey asked to approve the phone app that opened `page`, and nothing else:
    /// it starts no browser session, and a [`Ceremony::Login`] approves no app. Anyone can
    /// begin one, so it is kept with the sign-ins.
    AppSignIn {
        member: MemberId,
        /// As for a sign-in.
        passkeys: usize,
        page: Box<OpenPage>,
        state: Box<PasskeyAuthentication>,
    },
}

/// The kinds that need a session or a link to begin.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Enrollment,
    AddPasskey,
    Check,
}

impl Kind {
    fn budget(self) -> usize {
        match self {
            Self::Enrollment => MAX_ENROLLMENTS,
            Self::AddPasskey => MAX_ADD_PASSKEYS,
            Self::Check => MAX_CHECKS,
        }
    }
}

/// Where a ceremony is kept.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// In [`SignIns`], for one that anyone can begin.
    SignIns { passkeys: usize },
    /// In [`Table`], within its kind's budget.
    Table(Kind),
}

impl Ceremony {
    fn place(&self) -> Place {
        match self {
            Self::Enrollment { .. } => Place::Table(Kind::Enrollment),
            Self::AddPasskey { .. } => Place::Table(Kind::AddPasskey),
            Self::Check { .. } => Place::Table(Kind::Check),
            Self::Login { passkeys, .. } | Self::AppSignIn { passkeys, .. } => Place::SignIns {
                passkeys: *passkeys,
            },
        }
    }

    /// The session whose budget this counts in; an enrollment's invite is what limits it.
    fn session(&self) -> Option<SessionId> {
        match self {
            Self::Check { session, .. } | Self::AddPasskey { session, .. } => Some(*session),
            Self::Enrollment { .. } | Self::Login { .. } | Self::AppSignIn { .. } => None,
        }
    }
}

use super::identity::OpenPage;

struct Pending {
    ceremony: Ceremony,
    expires_at: Timestamp,
    /// Insertion order, to find a session's oldest.
    seq: u64,
}

#[derive(Default)]
struct Table {
    pending: HashMap<CeremonyId, Pending>,
    next_seq: u64,
    /// The checks answered last, oldest first.
    spent: VecDeque<CeremonyId>,
}

/// The `WebAuthn` relying party and its ceremonies in progress.
pub struct Passkeys {
    webauthn: Webauthn,
    ceremonies: Mutex<Table>,
    sign_ins: Mutex<SignIns<Ceremony>>,
}

impl fmt::Debug for Passkeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Passkeys").finish_non_exhaustive()
    }
}

impl Passkeys {
    /// The relying party for `public_url`: its host is the RP id and its
    /// origin the only accepted origin. RP name `coffer`; user verification
    /// is required.
    ///
    /// # Errors
    ///
    /// [`AuthError::Webauthn`] if `public_url` has no domain (an IP address
    /// cannot be a relying party) or is otherwise unusable.
    pub fn new(public_url: &Url) -> Result<Self, AuthError> {
        let rp_id = public_url
            .domain()
            .ok_or(AuthError::Webauthn(WebauthnError::Configuration))?;
        let origin = Url::parse(&public_url.origin().ascii_serialization())
            .map_err(|_| AuthError::Webauthn(WebauthnError::Configuration))?;
        let timeout = Duration::from_secs(CEREMONY_TTL.as_secs().unsigned_abs());
        let webauthn = WebauthnBuilder::new(rp_id, &origin)
            .and_then(|builder| builder.rp_name(RP_NAME).timeout(timeout).build())
            .map_err(AuthError::Webauthn)?;
        Ok(Self {
            webauthn,
            ceremonies: Mutex::new(Table::default()),
            sign_ins: Mutex::new(SignIns::default()),
        })
    }

    /// Registration options for `member`, excluding credentials it already
    /// has.
    pub(crate) fn start_registration(
        &self,
        member: MemberId,
        username: &Username,
        display_name: &DisplayName,
        exclude: Vec<CredentialID>,
    ) -> Result<(CreationChallengeResponse, PasskeyRegistration), AuthError> {
        self.webauthn
            .start_passkey_registration(
                member.as_uuid(),
                username.as_str(),
                display_name.as_str(),
                Some(exclude),
            )
            .map_err(AuthError::Webauthn)
    }

    /// Verifies a registration response against its ceremony state. A
    /// response that does not verify is the client's doing
    /// ([`AuthError::PasskeyRejected`]); a failure on the server's side
    /// (configuration, crypto backend) is [`AuthError::Webauthn`].
    pub(crate) fn finish_registration(
        &self,
        credential: &RegisterPublicKeyCredential,
        state: &PasskeyRegistration,
    ) -> Result<Passkey, AuthError> {
        self.webauthn
            .finish_passkey_registration(credential, state)
            .map_err(rejection)
    }

    /// Authentication options restricted to `passkeys`.
    pub(crate) fn start_authentication(
        &self,
        passkeys: &[Passkey],
    ) -> Result<(RequestChallengeResponse, PasskeyAuthentication), AuthError> {
        self.webauthn
            .start_passkey_authentication(passkeys)
            .map_err(AuthError::Webauthn)
    }

    /// Verifies an assertion against its ceremony state, requiring user
    /// verification. An assertion that does not verify is
    /// [`AuthError::PasskeyRejected`], carrying the cause so the caller can
    /// tell a counter regression (possible cloned credential) apart for
    /// logging; callers must still report every such failure the same way.
    /// A failure on the server's side is [`AuthError::Webauthn`].
    pub(crate) fn finish_authentication(
        &self,
        credential: &PublicKeyCredential,
        state: &PasskeyAuthentication,
    ) -> Result<AuthenticationResult, AuthError> {
        let result = self
            .webauthn
            .finish_passkey_authentication(credential, state)
            .map_err(rejection)?;
        // Required by the ceremony's policy already; checked again because
        // a sign-in must never rest on user presence alone.
        if result.user_verified() {
            Ok(result)
        } else {
            Err(AuthError::PasskeyRejected(WebauthnError::UserNotVerified))
        }
    }

    /// Stores `ceremony` until `now + CEREMONY_TTL`: a sign-in in
    /// [`SignIns`], where it is never refused. For the others, expired
    /// ceremonies are dropped first, and one beyond [`MAX_PER_SESSION`] evicts
    /// that session's oldest pending one of its kind.
    pub(crate) fn insert(
        &self,
        ceremony: Ceremony,
        now: Timestamp,
    ) -> Result<CeremonyId, AuthError> {
        let place = ceremony.place();
        let kind = match place {
            Place::SignIns { passkeys } => {
                // Declared first, so what left is destroyed once the lock is free.
                let mut removed = Vec::new();
                let id = self
                    .lock_sign_ins()?
                    .insert(ceremony, passkeys, now, &mut removed);
                return id;
            }
            Place::Table(kind) => kind,
        };
        let expires_at = expiry(now)?;
        let id = CeremonyId::random()?;
        let mut table = self.lock()?;
        table.pending.retain(|_, pending| pending.expires_at > now);
        if let Some(session) = ceremony.session() {
            let mut mine: Vec<(u64, CeremonyId)> = table
                .pending
                .iter()
                .filter(|(_, pending)| {
                    pending.ceremony.place() == place && pending.ceremony.session() == Some(session)
                })
                .map(|(id, pending)| (pending.seq, id.clone()))
                .collect();
            mine.sort_unstable_by_key(|(seq, _)| *seq);
            let excess = (mine.len() + 1).saturating_sub(MAX_PER_SESSION);
            for (_, oldest) in mine.into_iter().take(excess) {
                table.pending.remove(&oldest);
            }
        }
        let in_use = table
            .pending
            .values()
            .filter(|pending| pending.ceremony.place() == place)
            .count();
        if in_use >= kind.budget() {
            return Err(AuthError::Busy);
        }
        let seq = table.next_seq;
        table.next_seq = seq.wrapping_add(1);
        table.pending.insert(
            id.clone(),
            Pending {
                ceremony,
                expires_at,
                seq,
            },
        );
        Ok(id)
    }

    /// Removes ceremony `id` (it is single use) and returns it if it has not
    /// expired at `now`.
    pub(crate) fn take(&self, id: &CeremonyId, now: Timestamp) -> Result<Ceremony, AuthError> {
        // As in `insert`.
        let mut removed = Vec::new();
        let sign_in = self.lock_sign_ins()?.take(id, now, &mut removed);
        if let Some(sign_in) = sign_in {
            return Ok(sign_in);
        }
        let mut table = self.lock()?;
        let pending = table.pending.remove(id).ok_or(AuthError::CeremonyExpired)?;
        if pending.expires_at <= now {
            return Err(AuthError::CeremonyExpired);
        }
        if pending.ceremony.place() == Place::Table(Kind::Check) {
            if table.spent.len() == MAX_SPENT {
                table.spent.pop_front();
            }
            table.spent.push_back(id.clone());
        }
        Ok(pending.ceremony)
    }

    /// Whether `id` is a check answered lately. For the log only: a spent
    /// ceremony is refused for no longer being pending.
    pub(crate) fn spent(&self, id: &CeremonyId) -> Result<bool, AuthError> {
        Ok(self.lock()?.spent.contains(id))
    }

    fn lock(&self) -> Result<MutexGuard<'_, Table>, AuthError> {
        self.ceremonies
            .lock()
            .map_err(|_| AuthError::Internal("ceremony table lock poisoned"))
    }

    fn lock_sign_ins(&self) -> Result<MutexGuard<'_, SignIns<Ceremony>>, AuthError> {
        self.sign_ins
            .lock()
            .map_err(|_| AuthError::Internal("sign-in table lock poisoned"))
    }
}

/// When a ceremony begun at `now` expires.
fn expiry(now: Timestamp) -> Result<Timestamp, AuthError> {
    now.checked_add(CEREMONY_TTL)
        .map_err(|_| AuthError::Internal("ceremony expiry out of range"))
}

/// A failed ceremony verification: [`AuthError::PasskeyRejected`] when the
/// client's response is at fault, [`AuthError::Webauthn`] when the server is.
fn rejection(err: WebauthnError) -> AuthError {
    if server_fault(&err) {
        AuthError::Webauthn(err)
    } else {
        AuthError::PasskeyRejected(err)
    }
}

/// Whether a `WebAuthn` failure lies on the server's side: its relying party
/// configuration or stored credentials, or its crypto backend (OpenSSL). Every
/// other failure comes from what the client sent (attestation, challenge,
/// origin, flags, signature, encoding). The match is exhaustive (the enum is
/// not `non_exhaustive`), so a variant added by a webauthn-rs upgrade must be
/// classified here before the crate compiles.
fn server_fault(err: &WebauthnError) -> bool {
    match err {
        WebauthnError::Configuration
        | WebauthnError::ChallengePersistenceError
        | WebauthnError::AttestationCertificateTrustStoreEmpty
        | WebauthnError::MissingAttestationCaList
        | WebauthnError::OpenSSLError(_)
        | WebauthnError::OpenSSLErrorNoCurveName
        | WebauthnError::CredentialExistCheckError
        | WebauthnError::CredentialPersistenceError
        | WebauthnError::CredentialRetrievalError
        | WebauthnError::CredentialCounterUpdateFailure
        | WebauthnError::CredentialCompromiseReportFailure
        | WebauthnError::InconsistentUserVerificationPolicy
        | WebauthnError::InvalidUsername => true,
        WebauthnError::InvalidClientDataType
        | WebauthnError::MismatchedChallenge
        | WebauthnError::ChallengeNotFound
        | WebauthnError::InvalidRPOrigin
        | WebauthnError::InvalidRPIDHash
        | WebauthnError::UserNotPresent
        | WebauthnError::UserNotVerified
        | WebauthnError::InvalidExtensions
        | WebauthnError::AuthenticatorDataMissingExtension
        | WebauthnError::MissingAttestationCredentialData
        | WebauthnError::AttestationNotSupported
        | WebauthnError::AttestationStatementMapInvalid
        | WebauthnError::AttestationStatementResponseMissing
        | WebauthnError::AttestationStatementResponseInvalid
        | WebauthnError::AttestationStatementSigMissing
        | WebauthnError::AttestationStatementSigInvalid
        | WebauthnError::AttestationStatementVerMissing
        | WebauthnError::AttestationStatementVerInvalid
        | WebauthnError::AttestationStatementVerUnsupported
        | WebauthnError::AttestationStatementX5CMissing
        | WebauthnError::AttestationStatementX5CInvalid
        | WebauthnError::AttestationStatementAlgMissing
        | WebauthnError::AttestationStatementCertInfoMissing
        | WebauthnError::AttestationStatementMissingExtension
        | WebauthnError::AttestationStatementPubAreaMissing
        | WebauthnError::AttestationStatementAlgMismatch
        | WebauthnError::AttestationStatementAlgInvalid
        | WebauthnError::AttestationTrustFailure
        | WebauthnError::AttestationCertificateAAGUIDMismatch
        | WebauthnError::AttestationCertificateNonceMismatch
        | WebauthnError::AttestationTpmStInvalid
        | WebauthnError::AttestationTpmPubAreaMismatch
        | WebauthnError::AttestationTpmExtraDataInvalid
        | WebauthnError::AttestationTpmExtraDataMismatch
        | WebauthnError::AttestationTpmPubAreaHashUnknown
        | WebauthnError::AttestationTpmPubAreaHashInvalid
        | WebauthnError::AttestationTpmAttestCertifyInvalid
        | WebauthnError::AttestationCertificateRequirementsNotMet
        | WebauthnError::AttestationLeafCertMissing
        | WebauthnError::AttestationNotVerifiable
        | WebauthnError::AttestationUntrustedAaguid
        | WebauthnError::AttestationFormatMissingAaguid
        | WebauthnError::AttestationChainNotTrusted(_)
        | WebauthnError::AttestationCredentialSubjectKeyMismatch
        | WebauthnError::CertificatePublicKeyInvalid
        | WebauthnError::ParseBase64Failure(_)
        | WebauthnError::ParseCBORFailure(_)
        | WebauthnError::ParseJSONFailure(_)
        | WebauthnError::ParseNOMFailure
        | WebauthnError::ParseInsufficientBytesAvailable
        | WebauthnError::COSEKeyInvalidCBORValue
        | WebauthnError::COSEKeyInvalidType
        | WebauthnError::COSEKeyEDUnsupported
        | WebauthnError::COSEKeyECDSAXYInvalid
        | WebauthnError::COSEKeyRSANEInvalid
        | WebauthnError::COSEKeyECDSAInvalidCurve
        | WebauthnError::COSEKeyEDDSAXInvalid
        | WebauthnError::COSEKeyEDDSAInvalidCurve
        | WebauthnError::COSEKeyInvalidAlgorithm
        | WebauthnError::ECDSACurveInvalidNid
        | WebauthnError::CredentialMayNotBeHardwareBound
        | WebauthnError::CredentialInsecureCryptography
        | WebauthnError::CredentialAlreadyExists
        | WebauthnError::CredentialNotFound
        | WebauthnError::CredentialAlteredAlgFromRequest
        | WebauthnError::CredentialExcludedFromRequest
        | WebauthnError::CredentialPossibleCompromise
        | WebauthnError::CredentialBackupEligibilityInconsistent
        | WebauthnError::CredentialCrossOrigin
        | WebauthnError::TrustFailure
        | WebauthnError::AuthenticationFailure
        | WebauthnError::InvalidUserUniqueId
        | WebauthnError::SshPublicKeyBackupState
        | WebauthnError::SshPublicKeyEDUnsupported
        | WebauthnError::SshPublicKeyInvalidCurve
        | WebauthnError::SshPublicKeyInvalidPubkey
        | WebauthnError::SshPublicKeyInconsistentUserVerification => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{CeremonyId, Passkeys, rejection};
    use crate::auth::AuthError;
    use url::Url;
    use webauthn_rs::prelude::WebauthnError;

    #[test]
    fn server_side_failures_are_not_blamed_on_the_client() {
        for err in [
            WebauthnError::Configuration,
            WebauthnError::OpenSSLErrorNoCurveName,
            WebauthnError::MissingAttestationCaList,
            WebauthnError::InconsistentUserVerificationPolicy,
            WebauthnError::CredentialPersistenceError,
        ] {
            let mapped = rejection(err);
            assert!(matches!(mapped, AuthError::Webauthn(_)), "{mapped:?}");
        }
    }

    #[test]
    fn unverifiable_responses_are_the_clients_fault() {
        let json = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        for err in [
            WebauthnError::MismatchedChallenge,
            WebauthnError::InvalidRPOrigin,
            WebauthnError::UserNotVerified,
            WebauthnError::AttestationStatementSigInvalid,
            WebauthnError::CredentialExcludedFromRequest,
            WebauthnError::ParseNOMFailure,
            WebauthnError::ParseJSONFailure(json),
        ] {
            let mapped = rejection(err);
            assert!(
                matches!(mapped, AuthError::PasskeyRejected(_)),
                "{mapped:?}"
            );
        }
    }

    #[test]
    fn ceremony_ids_are_random_and_parse_back() {
        let a = CeremonyId::random().unwrap();
        let b = CeremonyId::random().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.as_str().parse::<CeremonyId>().unwrap(), a);
        assert_eq!(format!("{a:?}"), "CeremonyId(<redacted>)");
        for bad in ["", "short", &format!("{a}x"), &"=".repeat(43)] {
            assert!(
                matches!(bad.parse::<CeremonyId>(), Err(AuthError::CeremonyExpired)),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn relying_party_needs_a_domain() {
        Passkeys::new(&Url::parse("https://coffer.example").unwrap()).unwrap();
        assert!(matches!(
            Passkeys::new(&Url::parse("http://127.0.0.1:8080").unwrap()),
            Err(AuthError::Webauthn(_))
        ));
    }
}
