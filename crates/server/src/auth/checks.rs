//! Asking for the passkey again: what outlives a session is done only with an assertion made
//! for that one action, so a stolen signed-in browser alone can't take a member over.
//!
//! [`PasskeyChecks::begin`] binds a challenge to the member, the session and the whole action
//! ([`Guarded`]). The service performing the action calls [`PasskeyChecks::pass`] with the
//! action it is about to perform, inside its own write transaction and before its first write.
//! Both ask [`needs_check`], the one place that says which changes need none: those that only
//! take access away.

use std::sync::Arc;

use coffer_domain::identity::{Actor, DisplayName, Role, Scope, TokenName};
use coffer_domain::ids::{AgentTokenId, MemberId, PasskeyId};
use coffer_domain::policy::{
    Action, Denied, DenyReason, TokenAreas, TokenGrant, authorize, widens_grants,
};
use coffer_domain::time::Clock;
use coffer_store::{Store, StoreTx};
use jiff::{SignedDuration, Timestamp};
use webauthn_rs::prelude::{PublicKeyCredential, RequestChallengeResponse, WebauthnError};

use super::AuthError;
use super::agent_tokens::token_to_change;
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
    /// [`AuthError::Denied`] when the actor isn't signed in with a passkey (agents never are)
    /// or may not do this; [`AuthError::Unauthenticated`] when the session ended;
    /// [`AuthError::NotFound`] and [`AuthError::TokenInactive`] as the change itself;
    /// [`AuthError::Busy`]; storage failures.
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

    /// Refuses `what` unless it needs no check or `check` answers a challenge begun for exactly
    /// it, by this member, in this session. The challenge is spent whatever comes of it. Call
    /// it in the transaction of the change, before the first write.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] for an actor without a session, when `what` needs a check (an
    /// agent may still lower a role); [`AuthError::PasskeyCheckRequired`] without an answer; [`AuthError::CeremonyExpired`]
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
        let (id, credential) = match check {
            Check::Missing => return Err(AuthError::PasskeyCheckRequired),
            Check::Answered {
                ceremony,
                credential,
            } => (ceremony, credential),
            #[cfg(feature = "testkit")]
            Check::AssumedForTests => return Ok(()),
        };
        let Ceremony::Check {
            member,
            session,
            what: bound,
            passkeys,
            state,
        } = self.passkeys.take(&id, now)?
        else {
            return Err(AuthError::CeremonyExpired);
        };
        if member != actor.member || session != asking || *bound != *what {
            return Err(AuthError::CeremonyExpired);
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
            .inspect_err(|err| {
                if matches!(
                    err,
                    AuthError::PasskeyRejected(WebauthnError::CredentialPossibleCompromise)
                ) {
                    warn_counter_regression(member, named(credential.raw_id.as_ref()));
                }
            })?;
        let gone = || AuthError::PasskeyRejected(WebauthnError::CredentialNotFound);
        let passkey = named(result.cred_id().as_ref()).ok_or_else(gone)?;
        if record_use(tx, member, passkey, &result, now).await? {
            Ok(())
        } else {
            Err(gone())
        }
    }
}

/// The session behind `actor`: a check is a person's, so an agent never has one.
fn session_of(actor: &Actor, action: Action) -> Result<coffer_domain::ids::SessionId, AuthError> {
    actor.session().ok_or(AuthError::Denied(Denied {
        action,
        reason: DenyReason::SessionRequired,
    }))
}

/// Whether `what` gives access that could outlive the session, or takes away the member's own
/// way in. Narrowing a token and lowering a role don't: a person must be able to act fast.
async fn needs_check(
    tx: &mut StoreTx,
    actor: &Actor,
    now: Timestamp,
    what: &Guarded,
) -> Result<bool, AuthError> {
    Ok(match what {
        Guarded::AddPasskey { .. }
        | Guarded::RemovePasskey(_)
        | Guarded::CreateToken(_)
        | Guarded::CreateInvite { .. }
        | Guarded::CreateReenroll(_) => true,
        Guarded::ReplaceGrants { token, grants } => {
            let record = token_to_change(tx, actor, *token, now).await?;
            widens_grants(record.scope, &tx.token_grants(*token).await?, grants)
        }
        Guarded::ReplaceAreas { token, areas } => {
            let record = token_to_change(tx, actor, *token, now).await?;
            areas.widen(record.areas)
        }
        Guarded::SetRole { member, role } => {
            *role == Role::Admin && tx.get_member(*member).await?.role != Role::Admin
        }
    })
}
