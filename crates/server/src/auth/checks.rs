//! Asking for the passkey again: what outlives a session is done only with an assertion made
//! for that one action, so a stolen signed-in browser alone can't take a member over.
//!
//! [`PasskeyChecks::begin`] binds a challenge to the member, the session and the whole action
//! ([`Guarded`]). The service performing the action calls `PasskeyChecks::pass` with the
//! action it is about to perform, inside its own write transaction and before its first write.
//! Both ask `needs_check` (`checks/allowed.rs`), the one place that says what a change is
//! refused for and which changes need no check: those that only take access away.

mod allowed;

use std::sync::Arc;

use coffer_domain::identity::{Actor, DisplayName, Role, Scope, TokenName};
use coffer_domain::ids::{AgentTokenId, MemberId, PasskeyId, SessionId};
use coffer_domain::policy::{Action, Denied, DenyReason, TokenAreas, TokenGrant, authorize};
use coffer_domain::time::Clock;
use coffer_store::{Store, StoreTx};
use jiff::{SignedDuration, Timestamp};
use webauthn_rs::prelude::{PublicKeyCredential, RequestChallengeResponse, WebauthnError};

use self::allowed::needs_check;
use super::AuthError;
use super::credentials::{decode_passkey, record_use, warn_counter_regression};
use super::passkeys::{Ceremony, CeremonyId, Passkeys};

/// The agent token a member asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewToken {
    pub name: TokenName,
    pub scope: Scope,
    /// How long it works, from its creation; `None` never ends.
    pub lifetime: Option<SignedDuration>,
    /// None is uniform access at the scope.
    pub grants: Vec<TokenGrant>,
    pub areas: TokenAreas,
}

/// A change that may outlive the session asking for it, with everything it decides: a check
/// made for one is no good for another that differs in any part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Guarded {
    /// Adding the passkey that `registration` registers.
    AddPasskey {
        registration: CeremonyId,
        label: TokenName,
    },
    RemovePasskey(PasskeyId),
    CreateToken(NewToken),
    ReplaceGrants {
        token: AgentTokenId,
        grants: Vec<TokenGrant>,
    },
    ReplaceAreas {
        token: AgentTokenId,
        areas: TokenAreas,
    },
    CreateInvite {
        role: Role,
        display_name: Option<DisplayName>,
    },
    CreateReenroll(MemberId),
    SetRole {
        member: MemberId,
        role: Role,
    },
}

impl Guarded {
    /// What the policy asks of whoever does this, besides being signed in.
    fn action(&self) -> Action {
        match self {
            Self::AddPasskey { .. }
            | Self::RemovePasskey(_)
            | Self::CreateToken(_)
            | Self::ReplaceGrants { .. }
            | Self::ReplaceAreas { .. } => Action::ManageOwnCredentials,
            Self::CreateInvite { .. } | Self::CreateReenroll(_) => Action::IssueEnrollmentLink,
            Self::SetRole { .. } => Action::ManageMembers,
        }
    }

    /// The kind of change, for the log: nothing of what it decides.
    fn kind(&self) -> &'static str {
        match self {
            Self::AddPasskey { .. } => "add passkey",
            Self::RemovePasskey(_) => "remove passkey",
            Self::CreateToken(_) => "create token",
            Self::ReplaceGrants { .. } => "replace grants",
            Self::ReplaceAreas { .. } => "replace areas",
            Self::CreateInvite { .. } => "create invite",
            Self::CreateReenroll(_) => "create re-enroll link",
            Self::SetRole { .. } => "set role",
        }
    }
}

/// The answer to a challenge of [`PasskeyChecks::begin`], sent with the action it is for.
#[derive(Debug)]
pub enum Check {
    /// None was sent.
    Missing,
    Answered {
        ceremony: CeremonyId,
        credential: Box<PublicKeyCredential>,
    },
    /// Taken as passed, for tests that call a service about something else.
    #[cfg(feature = "testkit")]
    AssumedForTests,
}

/// Begins and verifies passkey checks.
pub struct PasskeyChecks {
    store: Store,
    passkeys: Arc<Passkeys>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for PasskeyChecks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PasskeyChecks").finish_non_exhaustive()
    }
}

impl PasskeyChecks {
    pub(super) fn new(store: Store, passkeys: Arc<Passkeys>, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            passkeys,
            clock,
        }
    }

    /// A challenge for `what`, listing the actor's own passkeys, or `None` when it needs no
    /// check.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] when the actor isn't signed in with a passkey (agents never are);
    /// [`AuthError::Unauthenticated`] when the session ended; what the change itself would be
    /// refused with; [`AuthError::Busy`]; storage failures.
    pub async fn begin(
        &self,
        actor: &Actor,
        what: Guarded,
    ) -> Result<Option<(CeremonyId, RequestChallengeResponse)>, AuthError> {
        authorize(actor, what.action())?;
        let session = session_of(actor, what.action())?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let needed = needs_check(&mut tx, actor, now, &what).await?;
        drop(tx);
        if !needed {
            return Ok(None);
        }
        let mut ids = Vec::new();
        let mut keys = Vec::new();
        for record in self.store.list_passkeys(actor.member).await? {
            let key = decode_passkey(&record)?;
            ids.push((key.cred_id().clone(), record.id));
            keys.push(key);
        }
        let (options, state) = self.passkeys.start_authentication(&keys)?;
        let ceremony = Ceremony::Check {
            member: actor.member,
            session,
            what: Box::new(what),
            passkeys: ids,
            state: Box::new(state),
        };
        Ok(Some((self.passkeys.insert(ceremony, now)?, options)))
    }

    /// Refuses `what` when it can't be done (`needs_check` decides), and unless it needs no
    /// check or `check` answers a challenge begun for exactly it, by this member, in this
    /// session. A challenge that is looked at is spent, whatever comes of it. Call it in the
    /// transaction of the change, before the first write. A refused check is logged once, with
    /// ids and the kind of action, never a name.
    ///
    /// # Errors
    ///
    /// Those of the change itself; [`AuthError::Denied`] for an actor without a session, when
    /// `what` needs a check (an agent may still lower a role);
    /// [`AuthError::PasskeyCheckRequired`] without an answer; [`AuthError::CeremonyExpired`]
    /// for a challenge that is unknown, spent, expired or made for something else;
    /// [`AuthError::PasskeyRejected`] when the answer doesn't verify or its passkey was removed
    /// meanwhile; storage failures.
    pub(super) async fn pass(
        &self,
        tx: &mut StoreTx,
        actor: &Actor,
        now: Timestamp,
        what: &Guarded,
        check: Check,
    ) -> Result<(), AuthError> {
        if !needs_check(tx, actor, now, what).await? {
            return Ok(());
        }
        let asking = session_of(actor, what.action())?;
        let refused = |reason: &'static str, err: AuthError| {
            tracing::warn!(
                member = %actor.member,
                session = %asking,
                action = %what.kind(),
                reason = %reason,
                "passkey check refused"
            );
            err
        };
        let (id, credential) = match check {
            Check::Missing => return Err(refused("missing", AuthError::PasskeyCheckRequired)),
            Check::Answered {
                ceremony,
                credential,
            } => (ceremony, credential),
            #[cfg(feature = "testkit")]
            Check::AssumedForTests => return Ok(()),
        };
        let replayed = self.passkeys.spent(&id)?;
        let taken = self.passkeys.take(&id, now).map_err(|err| match err {
            AuthError::CeremonyExpired if replayed => refused("replayed", err),
            // Or dropped for newer ones, lost in a restart or never begun: no longer known.
            AuthError::CeremonyExpired => refused("expired", err),
            other => other,
        })?;
        let Ceremony::Check {
            member,
            session,
            what: bound,
            passkeys,
            state,
        } = taken
        else {
            return Err(refused("other action", AuthError::CeremonyExpired));
        };
        if member != actor.member || session != asking {
            return Err(refused("other session", AuthError::CeremonyExpired));
        }
        if *bound != *what {
            return Err(refused("other action", AuthError::CeremonyExpired));
        }
        let named = |credential: &[u8]| {
            passkeys
                .iter()
                .find(|(id, _)| id.as_ref() == credential)
                .map(|(_, id)| *id)
        };
        let result = self
            .passkeys
            .finish_authentication(&credential, &state)
            .map_err(|err| {
                if matches!(
                    err,
                    AuthError::PasskeyRejected(WebauthnError::CredentialPossibleCompromise)
                ) {
                    warn_counter_regression(member, named(credential.raw_id.as_ref()));
                }
                // A signature OpenSSL can't even read comes as a server fault: logged too.
                refused("rejected", err)
            })?;
        let gone = || {
            let err = AuthError::PasskeyRejected(WebauthnError::CredentialNotFound);
            refused("rejected", err)
        };
        let passkey = named(result.cred_id().as_ref()).ok_or_else(gone)?;
        if record_use(tx, member, passkey, &result, now).await? {
            Ok(())
        } else {
            Err(gone())
        }
    }
}

/// The session behind `actor`: a check is a person's, so an agent never has one.
pub(super) fn session_of(actor: &Actor, action: Action) -> Result<SessionId, AuthError> {
    actor.session().ok_or(AuthError::Denied(Denied {
        action,
        reason: DenyReason::SessionRequired,
    }))
}
