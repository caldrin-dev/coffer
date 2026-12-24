//! Issuing the links that enroll someone: the token, its stored hash, its audit entry and
//! the address it is redeemed at.

use coffer_domain::audit::AuditActor;
use coffer_domain::ids::MemberId;
use coffer_store::{InviteKind, NewInvite, StoreTx};
use jiff::Timestamp;
use secrecy::ExposeSecret as _;
use url::Url;

use super::{Identity, invite_changes};
use crate::auth::{AuthError, audit};
use crate::secrets::{SecretToken, TokenKind, mint};

impl Identity {
    /// Mints an invite token, stores its hash with `kind`, audits
    /// `invite.create` and returns `<public_url>/<path>/<token>`.
    pub(super) async fn issue_invite(
        &self,
        tx: &mut StoreTx,
        now: Timestamp,
        kind: InviteKind,
        created_by: Option<MemberId>,
        actor: &AuditActor,
        path: &str,
    ) -> Result<Url, AuthError> {
        let token = mint(TokenKind::Invite);
        let expires_at = now
            .checked_add(self.config.invite_ttl)
            .map_err(|_| AuthError::Internal("invite expiry out of range"))?;
        let changes = invite_changes(&kind).set("expires_at", expires_at);
        let invite = tx
            .insert_invite(NewInvite {
                token_hash: self.key.hash(TokenKind::Invite, token.expose_secret()),
                kind,
                created_by,
                created_at: now,
                expires_at,
            })
            .await?;
        audit(
            tx,
            now,
            actor,
            "invite.create",
            "invite",
            invite.id,
            changes,
        )
        .await?;
        self.link(path, &token)
    }

    fn link(&self, path: &str, token: &SecretToken) -> Result<Url, AuthError> {
        // The configured public URL is a bare origin (see `Config`).
        let mut url = self.config.public_url.clone();
        url.path_segments_mut()
            .map_err(|()| AuthError::Internal("public URL cannot carry a path"))?
            .pop_if_empty()
            .push(path)
            .push(token.expose_secret());
        Ok(url)
    }
}
