//! A member's own passkeys, added and removed, and signing in with one.

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::{Actor, TokenName, Username};
use coffer_domain::ids::PasskeyId;
use coffer_domain::policy::{Action, authorize};
use coffer_store::StoreError;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse, WebauthnError,
};

use super::{Identity, add_passkey, member_actor};
use crate::auth::checks::{Check, Guarded};
use crate::auth::credentials::{decode_passkey, record_use, warn_counter_regression};
use crate::auth::passkeys::{Ceremony, CeremonyId};
use crate::auth::sessions::{self, SignedIn};
use crate::auth::{AuthError, audit};

impl Identity {
    /// Starts registering another passkey for the actor. Finishing it needs a check for
    /// [`Guarded::AddPasskey`] naming the ceremony returned here.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`] without [`Action::ManageOwnCredentials`] (agents
    /// never have it); [`AuthError::MemberDisabled`]; [`AuthError::Busy`];
    /// storage failures.
    pub async fn begin_add_passkey(
        &self,
        actor: &Actor,
    ) -> Result<(CeremonyId, CreationChallengeResponse), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        let member = self.store.get_member(actor.member).await?;
        if member.disabled_at.is_some() {
            return Err(AuthError::MemberDisabled);
        }
        let exclude = self.credential_ids(member.id).await?;
        let (options, state) = self.passkeys.start_registration(
            member.id,
            &member.username,
            &member.display_name,
            exclude,
        )?;
        let ceremony = Ceremony::AddPasskey {
            member: member.id,
            state: Box::new(state),
        };
        Ok((self.passkeys.insert(ceremony, now)?, options))
    }

    /// Finishes registering another passkey for the actor. `check` is answered by one the
    /// member has already, never by the new one.
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`]; [`AuthError::CeremonyExpired`] (also for a
    /// ceremony begun by someone else); [`AuthError::PasskeyRejected`];
    /// [`AuthError::PasskeyCheckRequired`]; [`AuthError::MemberDisabled`];
    /// [`AuthError::PasskeyAlreadyRegistered`]; [`AuthError::PasskeyPublic`];
    /// storage failures.
    pub async fn finish_add_passkey(
        &self,
        actor: &Actor,
        check: Check,
        ceremony: CeremonyId,
        label: TokenName,
        cred: RegisterPublicKeyCredential,
    ) -> Result<PasskeyId, AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        if tx.get_member(actor.member).await?.disabled_at.is_some() {
            return Err(AuthError::MemberDisabled);
        }
        let what = Guarded::AddPasskey {
            registration: ceremony.clone(),
            label: label.clone(),
        };
        self.checks.pass(&mut tx, actor, now, &what, check).await?;
        let Ceremony::AddPasskey { member, state } = self.passkeys.take(&ceremony, now)? else {
            return Err(AuthError::CeremonyExpired);
        };
        if member != actor.member {
            return Err(AuthError::CeremonyExpired);
        }
        let passkey = self.passkeys.finish_registration(&cred, &state)?;
        let id = add_passkey(&mut tx, &self.config, now, member, &label, &passkey, None).await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Removes one of the actor's passkeys, never the last one, and, in the
    /// same transaction, ends every session of the member but the actor's
    /// own: whoever holds the passkey's device may be signed in on it. Agent
    /// tokens stay. `check` is for [`Guarded::RemovePasskey`].
    ///
    /// # Errors
    ///
    /// [`AuthError::Denied`]; [`AuthError::NotFound`] (also for another
    /// member's passkey); [`AuthError::LastPasskey`];
    /// [`AuthError::PasskeyCheckRequired`], [`AuthError::CeremonyExpired`] and
    /// [`AuthError::PasskeyRejected`] when the check doesn't pass; storage
    /// failures.
    pub async fn remove_passkey(
        &self,
        actor: &Actor,
        check: Check,
        id: PasskeyId,
    ) -> Result<(), AuthError> {
        authorize(actor, Action::ManageOwnCredentials)?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let removed = tx.get_passkey(actor.member, id).await?;
        if tx.count_passkeys(actor.member).await? <= 1 {
            return Err(AuthError::LastPasskey);
        }
        let what = Guarded::RemovePasskey(id);
        self.checks.pass(&mut tx, actor, now, &what, check).await?;
        tx.delete_passkey(actor.member, id).await?;
        audit(
            &mut tx,
            now,
            &actor.into(),
            "passkey.remove",
            "passkey",
            id,
            AuditChanges::new().unset("label", removed.label),
        )
        .await?;
        sessions::end_all_but(&mut tx, now, &actor.into(), actor.member, actor.session()).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Starts signing in `username`. Sign-in is username-first: the options
    /// list that member's credentials.
    ///
    /// # Errors
    ///
    /// [`AuthError::LoginFailed`] for an unknown or disabled member, or one
    /// without passkeys; [`AuthError::Busy`]; storage failures.
    pub async fn begin_login(
        &self,
        username: &Username,
    ) -> Result<(CeremonyId, RequestChallengeResponse), AuthError> {
        let now = self.clock.now();
        let member = match self.store.get_member_by_username(username).await {
            Ok(member) if member.disabled_at.is_none() => member,
            Ok(_) | Err(StoreError::NotFound) => return Err(AuthError::LoginFailed),
            Err(err) => return Err(err.into()),
        };
        let passkeys = self
            .store
            .list_passkeys(member.id)
            .await?
            .iter()
            .map(decode_passkey)
            .collect::<Result<Vec<_>, _>>()?;
        if passkeys.is_empty() {
            return Err(AuthError::LoginFailed);
        }
        let (options, state) = self.passkeys.start_authentication(&passkeys)?;
        let ceremony = Ceremony::Login {
            member: member.id,
            state: Box::new(state),
        };
        Ok((self.passkeys.insert(ceremony, now)?, options))
    }

    /// Verifies a sign-in assertion and, in one transaction, stores the
    /// credential's new state, starts the session and audits
    /// `session.login`.
    ///
    /// # Errors
    ///
    /// [`AuthError::CeremonyExpired`]; [`AuthError::LoginFailed`] for any
    /// assertion that does not verify or a member disabled meanwhile;
    /// [`AuthError::Webauthn`] for a verification failure on the server's
    /// side; storage failures.
    pub async fn finish_login(
        &self,
        ceremony: CeremonyId,
        cred: PublicKeyCredential,
    ) -> Result<SignedIn, AuthError> {
        let now = self.clock.now();
        let Ceremony::Login { member, state } = self.passkeys.take(&ceremony, now)? else {
            return Err(AuthError::CeremonyExpired);
        };
        let records = self.store.list_passkeys(member).await;
        let named = |credential: &[u8]| {
            records
                .iter()
                .flatten()
                .find(|record| record.credential_id.as_slice() == credential)
                .map(|record| record.id)
        };
        let result = match self.passkeys.finish_authentication(&cred, &state) {
            Ok(result) => result,
            Err(AuthError::PasskeyRejected(cause)) => {
                if matches!(cause, WebauthnError::CredentialPossibleCompromise) {
                    warn_counter_regression(member, named(cred.raw_id.as_ref()));
                }
                return Err(AuthError::LoginFailed);
            }
            Err(err) => return Err(err),
        };
        let passkey = named(result.cred_id().as_ref());
        records?;
        let passkey = passkey.ok_or(AuthError::LoginFailed)?;

        let mut tx = self.store.begin_ceremony().await?;
        match tx.get_member(member).await {
            Ok(current) if current.disabled_at.is_none() => {}
            Ok(_) | Err(StoreError::NotFound) => return Err(AuthError::LoginFailed),
            Err(err) => return Err(err.into()),
        }
        if !record_use(&mut tx, member, passkey, &result, now).await? {
            return Err(AuthError::LoginFailed);
        }
        audit(
            &mut tx,
            now,
            &member_actor(member),
            "session.login",
            "member",
            member,
            AuditChanges::new().set("passkey", passkey),
        )
        .await?;
        let cookie = sessions::start(&mut tx, &self.key, &self.config, now, member).await?;
        tx.commit().await?;
        Ok(SignedIn { member, cookie })
    }
}
