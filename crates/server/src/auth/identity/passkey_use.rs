//! A member's own passkeys, added and removed, and signing in with one. What a sign-in in the
//! browser and one for the phone app (`app_sign_in.rs`) ask of the passkey is the same, and is
//! here: [`Identity::ask_member`], [`Identity::verify_member`] and [`Proven::record`].

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::{Actor, TokenName, Username};
use coffer_domain::ids::{MemberId, PasskeyId};
use coffer_domain::policy::{Action, authorize};
use coffer_store::{StoreError, StoreTx};
use jiff::Timestamp;
use webauthn_rs::prelude::{
    AuthenticationResult, CreationChallengeResponse, PasskeyAuthentication, PublicKeyCredential,
    RegisterPublicKeyCredential, RequestChallengeResponse, WebauthnError,
};

use super::{Identity, add_passkey, member_actor};
use crate::auth::checks::{Check, Guarded, session_of};
use crate::auth::credentials::{decode_passkey, record_use, warn_counter_regression};
use crate::auth::passkeys::{Ceremony, CeremonyId};
use crate::auth::sessions::{self, SignedIn};
use crate::auth::{AuthError, audit};

/// A challenge for any passkey of a member who may sign in.
pub(super) struct Asked {
    pub(super) member: MemberId,
    /// How many passkeys may answer, all held in `state`.
    pub(super) passkeys: usize,
    pub(super) state: PasskeyAuthentication,
    pub(super) options: RequestChallengeResponse,
}

/// A member whose passkey verified. It counts only once [`Proven::record`] accepted it, in the
/// transaction of what it is for.
pub(super) struct Proven {
    pub(super) member: MemberId,
    pub(super) passkey: PasskeyId,
    result: AuthenticationResult,
}

impl Proven {
    /// Stores the credential's new state in `tx`, once the member and the passkey were read
    /// again there.
    ///
    /// # Errors
    ///
    /// [`AuthError::LoginFailed`] for a member disabled or a passkey removed meanwhile; storage
    /// failures.
    pub(super) async fn record(&self, tx: &mut StoreTx, now: Timestamp) -> Result<(), AuthError> {
        match tx.get_member(self.member).await {
            Ok(current) if current.disabled_at.is_none() => {}
            Ok(_) | Err(StoreError::NotFound) => return Err(AuthError::LoginFailed),
            Err(err) => return Err(err.into()),
        }
        if record_use(tx, self.member, self.passkey, &self.result, now).await? {
            Ok(())
        } else {
            Err(AuthError::LoginFailed)
        }
    }
}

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
        let session = session_of(actor, Action::ManageOwnCredentials)?;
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
            session,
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
    /// ceremony begun in another session); [`AuthError::PasskeyRejected`];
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
        let what = Guarded::AddPasskey {
            registration: ceremony.clone(),
            label: label.clone(),
        };
        self.checks.pass(&mut tx, actor, now, &what, check).await?;
        let Ceremony::AddPasskey {
            member,
            session,
            state,
        } = self.passkeys.take(&ceremony, now)?
        else {
            return Err(AuthError::CeremonyExpired);
        };
        if member != actor.member || Some(session) != actor.session() {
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
        let what = Guarded::RemovePasskey(id);
        self.checks.pass(&mut tx, actor, now, &what, check).await?;
        let removed = tx.get_passkey(actor.member, id).await?;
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
    /// without passkeys; storage failures.
    pub async fn begin_login(
        &self,
        username: &Username,
    ) -> Result<(CeremonyId, RequestChallengeResponse), AuthError> {
        let now = self.clock.now();
        let asked = self.ask_member(username).await?;
        let ceremony = Ceremony::Login {
            member: asked.member,
            passkeys: asked.passkeys,
            state: Box::new(asked.state),
        };
        Ok((self.passkeys.insert(ceremony, now)?, asked.options))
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
        let Ceremony::Login { member, state, .. } = self.passkeys.take(&ceremony, now)? else {
            return Err(AuthError::CeremonyExpired);
        };
        let proven = self.verify_member(member, &state, &cred).await?;

        let mut tx = self.store.begin_ceremony().await?;
        proven.record(&mut tx, now).await?;
        audit(
            &mut tx,
            now,
            &member_actor(member),
            "session.login",
            "member",
            member,
            AuditChanges::new().set("passkey", proven.passkey),
        )
        .await?;
        let cookie = sessions::start(&mut tx, &self.key, &self.config, now, member).await?;
        tx.commit().await?;
        Ok(SignedIn { member, cookie })
    }

    /// A challenge for the passkeys of `username`.
    ///
    /// # Errors
    ///
    /// Those of [`Identity::begin_login`].
    pub(super) async fn ask_member(&self, username: &Username) -> Result<Asked, AuthError> {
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
        Ok(Asked {
            member: member.id,
            passkeys: passkeys.len(),
            state,
            options,
        })
    }

    /// Verifies the answer of one of `member`'s passkeys to the challenge of `state`.
    ///
    /// # Errors
    ///
    /// [`AuthError::LoginFailed`] for one that does not verify; [`AuthError::Webauthn`] for a
    /// failure on the server's side; storage failures.
    pub(super) async fn verify_member(
        &self,
        member: MemberId,
        state: &PasskeyAuthentication,
        cred: &PublicKeyCredential,
    ) -> Result<Proven, AuthError> {
        let records = self.store.list_passkeys(member).await;
        let named = |credential: &[u8]| {
            records
                .iter()
                .flatten()
                .find(|record| record.credential_id.as_slice() == credential)
                .map(|record| record.id)
        };
        let result = match self.passkeys.finish_authentication(cred, state) {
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
        Ok(Proven {
            member,
            passkey,
            result,
        })
    }
}
