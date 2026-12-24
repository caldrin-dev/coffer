//! Agent API tokens: creation, listing, revocation and resolution of a
//! presented bearer token to an actor. Only the keyed hash of a token is
//! stored, and the token itself is shown once, at creation. Creating one and
//! widening one need the member's passkey again (see [`super::checks`]).

use std::sync::Arc;

use coffer_domain::audit::{AuditChanges, AuditEntry};
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::AgentTokenId;
use coffer_domain::policy::{Action, GrantTarget, TokenAreas, TokenGrant, authorize};
use coffer_domain::time::Clock;
use coffer_store::{AgentTokenRecord, Member, NewAgentToken, Store, StoreError, StoreTx};
use jiff::{SignedDuration, Timestamp};
use secrecy::ExposeSecret as _;

use super::checks::{Check, Guarded, NewToken, PasskeyChecks};
use super::{AuthError, TOUCH_WAIT};
use crate::secrets::{SecretToken, ServerKey, TokenKind, agent_token_prefix, mint};

/// `last_used_at` is recorded at most this often per token.
const TOUCH_INTERVAL: SignedDuration = SignedDuration::from_mins(1);

/// The agent token service.
pub struct AgentTokens {
    store: Store,
    key: Arc<ServerKey>,
    clock: Arc<dyn Clock>,
    checks: Arc<PasskeyChecks>,
}

impl std::fmt::Debug for AgentTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentTokens").finish_non_exhaustive()
    }
}

impl AgentTokens {
    /// The service over `store`, with the identity service's `checks`.
    #[must_use]
    pub fn new(
        store: Store,
        key: Arc<ServerKey>,
        clock: Arc<dyn Clock>,
        checks: Arc<PasskeyChecks>,
    ) -> Self {
        Self {
            store,
            key,
            clock,
            checks,
        }
    }

    /// Creates a token for the acting member and returns it with its record.
    /// The secret is returned only here; listings carry just its prefix.
    /// Without grants the token has uniform access at its scope; with
    /// them, only the accounts they name, at their levels. It changes only
    /// what its areas name: at least one for a scope that writes, none for
    /// `read`. `check` is for [`Guarded::CreateToken`].
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] unless the actor signed in with a passkey
    /// ([`Action::ManageOwnCredentials`]) and the scope is within the member's
    /// role ceiling; [`AuthError::InvalidAreas`] when the areas break a rule
    /// of [`validate_areas`](coffer_domain::policy::validate_areas);
    /// [`AuthError::InvalidGrants`] when the grants break a rule of
    /// [`validate_grants`](coffer_domain::policy::validate_grants);
    /// [`AuthError::UnknownGrantedAccount`] when one names an account that
    /// does not exist; the refusals of [`PasskeyChecks`]; storage
    /// failures.
    pub async fn create(
        &self,
        actor: &Actor,
        check: Check,
        new: NewToken,
    ) -> Result<(AgentTokenRecord, SecretToken), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        let expires_at = new
            .lifetime
            .map(|lifetime| now.checked_add(lifetime))
            .transpose()
            .map_err(|_| AuthError::Internal("token expiry out of range"))?;
        let mut tx = self.store.begin_for(actor, now).await?;
        let what = Guarded::CreateToken(new.clone());
        self.checks.pass(&mut tx, actor, now, &what, check).await?;
        let secret = mint(TokenKind::Agent);
        let record = tx
            .insert_agent_token(NewAgentToken {
                member: actor.member,
                name: new.name,
                scope: new.scope,
                areas: new.areas,
                token_hash: self.key.hash(TokenKind::Agent, secret.expose_secret()),
                prefix: agent_token_prefix(secret.expose_secret()),
                created_at: now,
                expires_at,
            })
            .await?;
        tx.replace_token_grants(record.id, &new.grants).await?;
        tx.append_audit(
            now,
            &AuditEntry {
                actor: actor.into(),
                action: "token.create".to_owned(),
                entity_type: "agent_token".to_owned(),
                entity_id: record.id.to_string(),
                changes: if new.grants.is_empty() {
                    token_changes(&record)
                } else {
                    token_changes(&record).set("grants", grants_text(&new.grants))
                },
            },
        )
        .await?;
        tx.commit().await?;
        Ok((record, secret))
    }

    /// Replaces the grants of a token: the actor's own, or anyone's with
    /// [`Action::ManageMembers`]. Only a member signed in with a passkey may
    /// do either; agents never manage tokens. The change applies at the
    /// token's next request. The same grants again record nothing. Reaching
    /// anything new needs `check`, for [`Guarded::ReplaceGrants`]; narrowing
    /// needs none.
    ///
    /// The list can never be emptied: no grants means uniform access, so an
    /// empty list would silently widen a restricted token. To widen one,
    /// grant [`GrantTarget::All`], which the audit log shows.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] unless the actor signed in with a passkey;
    /// [`AuthError::NotFound`] for an unknown token, and also for another
    /// member's token when the actor may not manage members, so existence
    /// is not revealed; [`AuthError::TokenInactive`] for a revoked or
    /// expired one; [`AuthError::InvalidGrants`] when `grants` break a rule
    /// of [`validate_grants`](coffer_domain::policy::validate_grants), an
    /// empty list included;
    /// [`AuthError::UnknownGrantedAccount`] when one names an account that
    /// does not exist; the refusals of [`PasskeyChecks`]; storage
    /// failures.
    pub async fn replace_grants(
        &self,
        actor: &Actor,
        check: Check,
        id: AgentTokenId,
        grants: Vec<TokenGrant>,
    ) -> Result<(), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let what = Guarded::ReplaceGrants {
            token: id,
            grants: grants.clone(),
        };
        self.checks.pass(&mut tx, actor, now, &what, check).await?;
        let before = tx.token_grants(id).await?;
        let after_text = grants_text(&grants);
        if grants_text(&before) == after_text {
            return Ok(());
        }
        tx.replace_token_grants(id, &grants).await?;
        tx.append_audit(
            now,
            &AuditEntry {
                actor: actor.into(),
                action: "token.grants".to_owned(),
                entity_type: "agent_token".to_owned(),
                entity_id: id.to_string(),
                changes: if before.is_empty() {
                    AuditChanges::new().set("grants", after_text)
                } else {
                    AuditChanges::new().change("grants", grants_text(&before), after_text)
                },
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Replaces the areas of a token that writes, by whom and when
    /// [`Self::replace_grants`] allows, a new area needing `check`, for
    /// [`Guarded::ReplaceAreas`]. They can't be emptied: a token that
    /// should change nothing is made with the `read` scope. The same areas
    /// again record nothing.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`], [`AuthError::NotFound`] and
    /// [`AuthError::TokenInactive`] as [`Self::replace_grants`];
    /// [`AuthError::InvalidAreas`] when `areas` break a rule of
    /// [`validate_areas`](coffer_domain::policy::validate_areas); the refusals
    /// of [`PasskeyChecks`]; storage failures.
    pub async fn replace_areas(
        &self,
        actor: &Actor,
        check: Check,
        id: AgentTokenId,
        areas: TokenAreas,
    ) -> Result<(), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let what = Guarded::ReplaceAreas { token: id, areas };
        self.checks.pass(&mut tx, actor, now, &what, check).await?;
        let record = tx.get_agent_token(id).await?;
        if record.areas == areas {
            return Ok(());
        }
        tx.replace_token_areas(id, areas).await?;
        tx.append_audit(
            now,
            &AuditEntry {
                actor: actor.into(),
                action: "token.areas".to_owned(),
                entity_type: "agent_token".to_owned(),
                entity_id: id.to_string(),
                changes: AuditChanges::new().change(
                    "areas",
                    record.areas.to_string(),
                    areas.to_string(),
                ),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The acting member's own tokens, including revoked and expired ones.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] unless the actor signed in with a passkey;
    /// storage failures.
    pub async fn list_own(&self, actor: &Actor) -> Result<Vec<AgentTokenRecord>, AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        Ok(self.store.list_agent_tokens(Some(actor.member)).await?)
    }

    /// Every member's tokens.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] unless the actor signed in with a passkey and
    /// has [`Action::ManageMembers`]; storage failures.
    pub async fn list_all(&self, actor: &Actor) -> Result<Vec<AgentTokenRecord>, AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        authorize(actor, Action::ManageMembers)?;
        Ok(self.store.list_agent_tokens(None).await?)
    }

    /// Revokes a token: the actor's own, or anyone's with
    /// [`Action::ManageMembers`]. Only a member signed in with a passkey may
    /// do either; agents never manage tokens. Revoking a token that is
    /// revoked already succeeds without a second audit entry.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] unless the actor signed in with a passkey;
    /// [`AuthError::NotFound`] for an unknown token, and also for another
    /// member's token when the actor may not manage members, so existence
    /// is not revealed; storage failures.
    pub async fn revoke(&self, actor: &Actor, id: AgentTokenId) -> Result<(), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let record = match self.store.get_agent_token(id).await {
            Ok(record)
                if record.member == actor.member
                    || authorize(actor, Action::ManageMembers).is_ok() =>
            {
                record
            }
            Ok(_) | Err(StoreError::NotFound) => return Err(AuthError::NotFound),
            Err(err) => return Err(err.into()),
        };
        if record.revoked_at.is_some() {
            return Ok(());
        }
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        tx.revoke_agent_token(id, now).await?;
        tx.append_audit(
            now,
            &AuditEntry {
                actor: actor.into(),
                action: "token.revoke".to_owned(),
                entity_type: "agent_token".to_owned(),
                entity_id: id.to_string(),
                changes: token_changes(&record),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The actor behind a presented bearer token. The member is read from
    /// the store on every call, so a role change or a disabled member takes
    /// effect at the next request. `last_used_at` is recorded at most once a
    /// minute, and left to the next request when it waits in the write line
    /// for longer than a second; the token and the member are read again
    /// after it.
    ///
    /// # Errors
    ///
    /// [`AuthError::Unauthenticated`] for an unknown, revoked or expired
    /// token or a disabled member; storage failures.
    pub async fn resolve(&self, bearer: &str) -> Result<Actor, AuthError> {
        let now = self.clock.now();
        let hash = self.key.hash(TokenKind::Agent, bearer);
        let (mut token, mut member) = self.live(&hash, now).await?;
        let stale = token
            .last_used_at
            .is_none_or(|last| now.duration_since(last) >= TOUCH_INTERVAL);
        if stale {
            tracing::debug!(token = %token.id, "recording token use");
            match self.touch(token.id, now).await {
                // Revoked while this request was in flight.
                Err(StoreError::NotFound) => return Err(AuthError::Unauthenticated),
                // Usage tracking is best effort: the token is valid.
                Err(err) => {
                    tracing::warn!(token = %token.id, error = ?err, "could not record token use");
                }
                Ok(()) => {}
            }
            // That may have waited behind the write that ended the token or changed its
            // member, whether or not the use was recorded after it.
            (token, member) = self.live(&hash, self.clock.now()).await?;
        }
        Ok(Actor {
            member: member.id,
            role: member.role,
            via: Via::Agent {
                token: token.id,
                scope: token.scope,
                areas: token.areas,
            },
        })
    }

    /// The member and token behind an agent actor.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] without [`Action::ReadHousehold`];
    /// [`AuthError::NotFound`] if the actor is not an agent or its token is
    /// gone; storage failures.
    pub async fn describe(&self, actor: &Actor) -> Result<(Member, AgentTokenRecord), AuthError> {
        authorize(actor, Action::ReadHousehold)?;
        let Via::Agent { token, .. } = actor.via else {
            return Err(AuthError::NotFound);
        };
        let record = self.store.get_agent_token(token).await?;
        let member = self.store.get_member(actor.member).await?;
        Ok((member, record))
    }

    async fn touch(&self, id: AgentTokenId, now: Timestamp) -> Result<(), StoreError> {
        let Some(turn) = self.store.write_turn_within(TOUCH_WAIT).await else {
            tracing::debug!(token = %id, "a write kept token use from being recorded");
            return Ok(());
        };
        let mut tx = turn.begin().await?;
        tx.touch_agent_token(id, now).await?;
        tx.commit().await
    }

    /// The token behind `hash` and its member, if both hold at `now`.
    async fn live(
        &self,
        hash: &[u8; 32],
        now: Timestamp,
    ) -> Result<(AgentTokenRecord, Member), AuthError> {
        let token = match self.store.find_live_agent_token(hash, now).await {
            Ok(token) => token,
            Err(StoreError::NotFound) => return Err(AuthError::Unauthenticated),
            Err(err) => return Err(err.into()),
        };
        match self.store.get_member(token.member).await {
            Ok(member) if member.disabled_at.is_none() => Ok((token, member)),
            Ok(_) | Err(StoreError::NotFound) => Err(AuthError::Unauthenticated),
            Err(err) => Err(err.into()),
        }
    }
}

/// The working token `id`, for `actor` to change: its own, or anyone's when it may
/// manage members. Another member's is otherwise missing.
pub(super) async fn token_to_change(
    tx: &mut StoreTx,
    actor: &Actor,
    id: AgentTokenId,
    now: Timestamp,
) -> Result<AgentTokenRecord, AuthError> {
    let record = match tx.get_agent_token(id).await {
        Ok(record)
            if record.member == actor.member || authorize(actor, Action::ManageMembers).is_ok() =>
        {
            record
        }
        Ok(_) | Err(StoreError::NotFound) => return Err(AuthError::NotFound),
        Err(err) => return Err(err.into()),
    };
    if record.revoked_at.is_some() || record.expires_at.is_some_and(|at| at <= now) {
        return Err(AuthError::TokenInactive);
    }
    Ok(record)
}

/// Checks that every account `grants` names exists.
pub(super) async fn accounts_exist(
    tx: &mut StoreTx,
    grants: &[TokenGrant],
) -> Result<(), AuthError> {
    for grant in grants {
        if let GrantTarget::Account(account) = grant.target {
            match tx.get_account(account).await {
                Ok(_) => {}
                Err(StoreError::NotFound) => return Err(AuthError::UnknownGrantedAccount),
                Err(err) => return Err(err.into()),
            }
        }
    }
    Ok(())
}

/// What a token's audit entries record: who it belongs to and what it may
/// do, never the secret or its hash.
fn token_changes(record: &AgentTokenRecord) -> AuditChanges {
    let changes = AuditChanges::new()
        .set("member", record.member)
        .set("name", record.name.as_str())
        .set("scope", record.scope.as_str())
        .set("expires_at", record.expires_at);
    if record.areas == TokenAreas::NONE {
        changes
    } else {
        changes.set("areas", record.areas.to_string())
    }
}

/// The canonical text of `grants` for the audit log: `all` first, then by
/// account id, each `target=level`, comma-separated
/// (`all=balances,<id>=write`).
fn grants_text(grants: &[TokenGrant]) -> String {
    let mut sorted = grants.to_vec();
    sorted.sort_by_key(|grant| grant.target);
    sorted
        .iter()
        .map(|grant| format!("{}={}", grant.target, grant.level.as_str()))
        .collect::<Vec<_>>()
        .join(",")
}
