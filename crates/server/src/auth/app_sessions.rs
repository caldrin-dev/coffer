//! The phone app's sessions once a passkey approved one: the one-use code the app exchanges for
//! its token, what a presented token stands for, listing and ending. The approval itself is
//! `identity/app_sign_in.rs`.
//!
//! A code lives in memory only, as a hash, beside the id of the session it opens and the
//! challenge its verifier has to answer. The session is stored first, waiting: whatever ends a
//! member's access ends it there, so a code never outlives an end.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use coffer_domain::audit::{AuditActor, AuditChanges};
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::{AppSessionId, MemberId};
use coffer_domain::policy::{Action, authorize};
use coffer_domain::time::Clock;
use coffer_store::{AppSessionRecord, Member, Store, StoreError};
use jiff::{SignedDuration, Timestamp};
use secrecy::ExposeSecret as _;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

use super::sessions::{active_member, audit_ended_apps, begin_touch, end_apps, use_is_due};
use super::{AuthError, audit};
use crate::secrets::{SecretToken, ServerKey, TokenKind, mint};

/// How long a code may be exchanged, and its session waits.
pub const APP_CODE_TTL: SignedDuration = SignedDuration::from_secs(60);

/// Codes kept at once for one member; a new one drops that member's oldest.
const MAX_CODES_PER_MEMBER: usize = 4;

/// Codes kept at once for everybody. Only a verified passkey makes one.
const MAX_CODES: usize = 32;

/// What a code opens, and what must come with it.
#[derive(Clone, Copy)]
struct Code {
    session: AppSessionId,
    member: MemberId,
    /// The SHA-256 of the verifier only the app that asked holds.
    challenge: [u8; 32],
    expires_at: Timestamp,
    /// Insertion order, to find the oldest.
    seq: u64,
}

#[derive(Default)]
struct Codes {
    /// By the keyed hash of the code.
    waiting: HashMap<[u8; 32], Code>,
    next_seq: u64,
}

impl Codes {
    fn drop_oldest(&mut self, of: Option<MemberId>) {
        let oldest = self
            .waiting
            .iter()
            .filter(|(_, code)| of.is_none_or(|member| code.member == member))
            .min_by_key(|(_, code)| code.seq)
            .map(|(hash, _)| *hash);
        if let Some(hash) = oldest {
            self.waiting.remove(&hash);
        }
    }
}

/// An app that has just been given its token.
#[derive(Debug)]
pub struct AppSignedIn {
    /// Shown only here.
    pub token: SecretToken,
    pub session: AppSessionRecord,
    pub member: Member,
}

/// The app session service.
pub struct AppSessions {
    store: Store,
    key: Arc<ServerKey>,
    clock: Arc<dyn Clock>,
    codes: Mutex<Codes>,
}

impl std::fmt::Debug for AppSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppSessions").finish_non_exhaustive()
    }
}

impl AppSessions {
    pub(super) fn new(store: Store, key: Arc<ServerKey>, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            key,
            clock,
            codes: Mutex::new(Codes::default()),
        }
    }

    /// A code that opens the waiting `session` of `member` until `expires_at`, once, to whoever
    /// holds the verifier behind `challenge`.
    pub(super) fn issue_code(
        &self,
        session: AppSessionId,
        member: MemberId,
        challenge: [u8; 32],
        now: Timestamp,
        expires_at: Timestamp,
    ) -> Result<SecretToken, AuthError> {
        let code = mint(TokenKind::AppCode);
        let hash = self.key.hash(TokenKind::AppCode, code.expose_secret());
        let mut codes = self.lock()?;
        codes.waiting.retain(|_, waiting| waiting.expires_at > now);
        let own = codes
            .waiting
            .values()
            .filter(|waiting| waiting.member == member)
            .count();
        if own >= MAX_CODES_PER_MEMBER {
            codes.drop_oldest(Some(member));
        }
        if codes.waiting.len() >= MAX_CODES {
            codes.drop_oldest(None);
        }
        let seq = codes.next_seq;
        codes.next_seq = seq.wrapping_add(1);
        codes.waiting.insert(
            hash,
            Code {
                session,
                member,
                challenge,
                expires_at,
                seq,
            },
        );
        Ok(code)
    }

    /// Exchanges `code` for the token of the session it opens, and audits `app_session.start`.
    /// Any try spends the code. `verifier` must be the text whose SHA-256 the app sent when it
    /// opened the sign-in page.
    ///
    /// # Errors
    ///
    /// [`AuthError::AppCodeRefused`] whatever is wrong with the code, the verifier, the session
    /// or its member, never saying which; storage failures.
    pub async fn exchange(&self, code: &str, verifier: &str) -> Result<AppSignedIn, AuthError> {
        let now = self.clock.now();
        let hash = self.key.hash(TokenKind::AppCode, code);
        let found = self.lock()?.waiting.remove(&hash);
        let waiting = found.ok_or(AuthError::AppCodeRefused)?;
        let answered: [u8; 32] = Sha256::digest(verifier.as_bytes()).into();
        let matches = bool::from(answered.ct_eq(&waiting.challenge));
        if !matches || waiting.expires_at <= now {
            return Err(AuthError::AppCodeRefused);
        }
        let token = mint(TokenKind::App);
        let token_hash = self.key.hash(TokenKind::App, token.expose_secret());
        let mut tx = self.store.begin_ceremony().await?;
        // Ended since the passkey, or its member disabled: the store says so under the lock.
        let session = tx
            .start_app_session(waiting.session, token_hash, now)
            .await
            .map_err(refused_when_gone)?;
        let member = tx
            .get_member(session.member)
            .await
            .map_err(refused_when_gone)?;
        audit(
            &mut tx,
            now,
            &AuditActor::Member {
                member: member.id,
                agent: None,
            },
            "app_session.start",
            "app_session",
            session.id,
            AuditChanges::new().set("label", session.label.as_str()),
        )
        .await?;
        tx.commit().await?;
        Ok(AppSignedIn {
            token,
            session,
            member,
        })
    }

    /// The actor behind an app's `token`. The member is read on every call, so a role change or
    /// a disabled member takes effect at the next request. Use is recorded, and the idle expiry
    /// slid, at most once a minute; failing to record it does not fail the request, nor does
    /// waiting in the write line for longer than a second: the next request records it. The
    /// session and the member are read again after it.
    ///
    /// # Errors
    ///
    /// [`AuthError::Unauthenticated`] for an unknown, ended or expired session or a disabled
    /// member; storage failures.
    pub async fn resolve(&self, token: &str) -> Result<Actor, AuthError> {
        let now = self.clock.now();
        let hash = self.key.hash(TokenKind::App, token);
        let (mut session, mut member) = self.live(&hash, now).await?;
        if use_is_due(Some(session.last_used_at), now) {
            match self.touch(session.id, now).await {
                // Ended while this request was in flight.
                Err(StoreError::NotFound) => return Err(AuthError::Unauthenticated),
                // Best effort: the session holds, and the next request tries again.
                Err(err) => {
                    tracing::warn!(app_session = %session.id, error = ?err, "could not record app session use");
                }
                Ok(()) => {}
            }
            // That may have waited behind the write that ended the session or changed its
            // member, whether or not the use was recorded after it.
            (session, member) = self.live(&hash, self.clock.now()).await?;
        }
        Ok(Actor {
            member: member.id,
            role: member.role,
            via: Via::App(session.id),
        })
    }

    /// The session behind `hash` and its member, if both hold at `now`.
    async fn live(
        &self,
        hash: &[u8; 32],
        now: Timestamp,
    ) -> Result<(AppSessionRecord, Member), AuthError> {
        let session = match self.store.find_live_app_session(hash, now).await {
            Ok(session) => session,
            Err(StoreError::NotFound) => return Err(AuthError::Unauthenticated),
            Err(err) => return Err(err.into()),
        };
        let member = active_member(&self.store, session.member).await?;
        Ok((session, member))
    }

    async fn touch(&self, id: AppSessionId, now: Timestamp) -> Result<(), StoreError> {
        let Some(mut tx) = begin_touch(&self.store).await? else {
            tracing::debug!(app_session = %id, "a write kept app session use from being recorded");
            return Ok(());
        };
        if !use_is_due(Some(tx.app_session_last_used(id).await?), now) {
            return Ok(());
        }
        tx.touch_app_session(id, now).await?;
        tx.commit_quietly(coffer_store::Quiet::LastUse).await
    }

    /// The session `actor` came with, and its member.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] without [`Action::ReadHousehold`]; [`AuthError::NotFound`] if the
    /// actor didn't come with one; storage failures.
    pub async fn current(&self, actor: &Actor) -> Result<(Member, AppSessionRecord), AuthError> {
        authorize(actor, Action::ReadHousehold)?;
        let id = actor.app().ok_or(AuthError::NotFound)?;
        let sessions = self
            .store
            .list_app_sessions(actor.member, self.clock.now())
            .await?;
        let session = sessions
            .into_iter()
            .find(|session| session.id == id)
            .ok_or(AuthError::Unauthenticated)?;
        let member = self.store.get_member(actor.member).await?;
        Ok((member, session))
    }

    /// Signs the app out: ends the session `actor` came with, and audits `app_session.end`.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] without [`Action::WriteHousehold`]; [`AuthError::NotFound`] if the
    /// actor didn't come with one; storage failures.
    pub async fn end_current(&self, actor: &Actor) -> Result<(), AuthError> {
        authorize(actor, Action::WriteHousehold)?;
        let id = actor.app().ok_or(AuthError::NotFound)?;
        self.end_one(actor, id).await
    }

    /// The acting member's apps that are signed in, oldest first.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] unless the actor signed in with a passkey in a browser; storage
    /// failures.
    pub async fn list_own(&self, actor: &Actor) -> Result<Vec<AppSessionRecord>, AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        Ok(self.store.list_app_sessions(actor.member, now).await?)
    }

    /// Ends one of the acting member's app sessions, and audits `app_session.end`.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] as [`Self::list_own`]; [`AuthError::NotFound`] for one that ended,
    /// or is another member's; storage failures.
    pub async fn end_own(&self, actor: &Actor, id: AppSessionId) -> Result<(), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        self.end_one(actor, id).await
    }

    /// Ends every app session of the acting member, those waiting for their code included, and
    /// audits each.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] as [`Self::list_own`]; storage failures.
    pub async fn end_all_own(&self, actor: &Actor) -> Result<(), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        end_apps(&mut tx, now, &actor.into(), actor.member).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn end_one(&self, actor: &Actor, id: AppSessionId) -> Result<(), AuthError> {
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let ended = tx.end_app_session(actor.member, id, now).await?;
        audit_ended_apps(&mut tx, now, &actor.into(), &[ended]).await?;
        tx.commit().await?;
        Ok(())
    }

    fn lock(&self) -> Result<MutexGuard<'_, Codes>, AuthError> {
        self.codes
            .lock()
            .map_err(|_| AuthError::Internal("app code table lock poisoned"))
    }
}

fn refused_when_gone(err: StoreError) -> AuthError {
    match err {
        StoreError::NotFound => AuthError::AppCodeRefused,
        other => other.into(),
    }
}
