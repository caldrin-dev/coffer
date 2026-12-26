//! Who a write transaction is for. A request's credential is read before its body is, and
//! may be ended while the body or the write lock is waited for, so it is read again here,
//! once the lock is held: from then on nothing can end it before the transaction does.

use coffer_domain::audit::AuditActor;
use coffer_domain::identity::{Actor, Role, Via};
use jiff::Timestamp;

use crate::convert::parsed;
use crate::{IdempotencyOwner, Quiet, Reservation, Store, StoreError, StoreTx};

/// Whose changes a transaction may record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Writer {
    /// The server's own, for nobody.
    System,
    /// Those of an actor whose credential held when the transaction began.
    Actor(AuditActor),
    /// Those of a member who proves who they are in the transaction itself.
    Ceremony,
}

impl Writer {
    /// Refuses an audit entry by an actor nothing in this transaction has checked. Every
    /// change is audited, so a write that forgot [`Store::begin_for`] fails here and is
    /// rolled back.
    pub(crate) fn check(&self, by: &AuditActor) -> Result<(), StoreError> {
        let checked = match (self, by) {
            (_, AuditActor::System { .. })
            | (Self::Ceremony, AuditActor::Member { agent: None, .. }) => true,
            (Self::Actor(actor), by) => actor == by,
            (Self::System | Self::Ceremony, AuditActor::Member { .. } | AuditActor::App { .. }) => {
                false
            }
        };
        if checked {
            Ok(())
        } else {
            Err(StoreError::Invalid(
                "a change by an actor this transaction did not check",
            ))
        }
    }
}

impl Store {
    /// Start a write transaction for what `actor` asked, as [`Store::begin`] does, and check
    /// inside it that the actor still holds: the session, app session or token is neither
    /// ended nor expired at `now`, the member isn't disabled, and one who came as an admin
    /// still is.
    ///
    /// # Errors
    ///
    /// [`StoreError::ActorGone`] and [`StoreError::NoLongerAdmin`] when they don't; those of
    /// [`Store::begin`].
    pub async fn begin_for(&self, actor: &Actor, now: Timestamp) -> Result<StoreTx, StoreError> {
        let mut tx = self.begin_checked(actor, now).await?;
        if actor.agent().is_some() {
            // Boxed, as every write's future holds this one.
            Box::pin(tx.note_whole_bills(*actor, self.whole_bills.clone())).await?;
        }
        tx.asked_by(actor, now);
        Ok(tx)
    }

    /// Reserves `key` for the request of `actor` whose hash is `hash`, as one of `owner`'s keys, in
    /// a transaction of its own that moves no number of changes. It matches nothing that somebody
    /// else left to be matched, as that would go uncounted, and looks at no bill: it writes nothing
    /// but the key.
    ///
    /// # Errors
    ///
    /// Those of [`Store::begin_for`], and a stored key that no longer parses.
    pub async fn reserve_key(
        &self,
        actor: &Actor,
        owner: IdempotencyOwner,
        (key, hash): (&str, [u8; 32]),
        now: Timestamp,
    ) -> Result<Reservation, StoreError> {
        let mut tx = self.begin_checked(actor, now).await?;
        let reservation = tx.reserve_idempotency(owner, key, hash, now).await?;
        tx.commit_quietly(Quiet::IdempotencyKey).await?;
        Ok(reservation)
    }

    /// What is written in it isn't held to the bills that members closed, so it stays in here.
    async fn begin_checked(&self, actor: &Actor, now: Timestamp) -> Result<StoreTx, StoreError> {
        let (writer, credential) = (Writer::Actor(actor.into()), (&actor.via).into());
        let mut tx = self.begin_as(writer, Some(credential)).await?;
        let now = now.as_millisecond();
        let query = match actor.via {
            Via::Session(session) => sqlx::query(
                "SELECT m.role FROM sessions c JOIN members m ON m.id = c.member_id \
                 WHERE c.id = ? AND m.id = ? AND m.disabled_at IS NULL \
                 AND c.idle_expires_at > ? AND c.absolute_expires_at > ?",
            )
            .bind(session.to_string())
            .bind(actor.member.to_string())
            .bind(now)
            .bind(now),
            Via::App(app) => sqlx::query(
                "SELECT m.role FROM app_sessions c JOIN members m ON m.id = c.member_id \
                 WHERE c.id = ? AND m.id = ? AND m.disabled_at IS NULL \
                 AND c.token_hash IS NOT NULL AND c.ended_at IS NULL \
                 AND c.idle_expires_at > ? AND c.absolute_expires_at > ?",
            )
            .bind(app.to_string())
            .bind(actor.member.to_string())
            .bind(now)
            .bind(now),
            Via::Agent { token, .. } => sqlx::query(
                "SELECT m.role FROM agent_tokens c JOIN members m ON m.id = c.member_id \
                 WHERE c.id = ? AND m.id = ? AND m.disabled_at IS NULL \
                 AND c.revoked_at IS NULL AND (c.expires_at IS NULL OR c.expires_at > ?)",
            )
            .bind(token.to_string())
            .bind(actor.member.to_string())
            .bind(now),
        };
        let row = query
            .fetch_optional(&mut *tx.tx)
            .await
            .map_err(StoreError::from_sqlx)?
            .ok_or(StoreError::ActorGone)?;
        if actor.role == Role::Admin && parsed::<Role>(&row, "role")? != Role::Admin {
            return Err(StoreError::NoLongerAdmin);
        }
        Ok(tx)
    }

    /// Start a write transaction in which a member proves who they are: a passkey or a link
    /// is redeemed, or the session that asks is itself ended. Anything else a member asks for
    /// goes through [`Store::begin_for`].
    ///
    /// # Errors
    ///
    /// Those of [`Store::begin`].
    pub async fn begin_ceremony(&self) -> Result<StoreTx, StoreError> {
        self.begin_as(Writer::Ceremony, None).await
    }
}

#[cfg(test)]
mod tests {
    use coffer_domain::ids::{AgentTokenId, AppSessionId, MemberId};

    use super::*;

    /// What makes forgetting [`Store::begin_for`] fail instead of write.
    #[test]
    fn only_the_actor_a_transaction_checked_is_recorded() {
        let by = |agent| AuditActor::Member {
            member: MemberId::new(),
            agent,
        };
        let (person, token) = (by(None), by(Some(AgentTokenId::new())));
        let server = AuditActor::System {
            reason: "sync".to_owned(),
        };

        assert!(Writer::System.check(&person).is_err());
        assert!(Writer::System.check(&token).is_err());
        assert!(Writer::Ceremony.check(&token).is_err());
        assert!(Writer::Actor(person.clone()).check(&by(None)).is_err());
        assert!(Writer::Actor(person.clone()).check(&token).is_err());

        assert!(Writer::Actor(person.clone()).check(&person).is_ok());
        assert!(Writer::Ceremony.check(&person).is_ok());
        assert!(Writer::System.check(&server).is_ok());
        assert!(Writer::Actor(person).check(&server).is_ok());
    }

    /// The app is never taken for its member proving who they are.
    #[test]
    fn an_app_session_is_recorded_only_where_it_was_checked() {
        let member = MemberId::new();
        let by = |app| AuditActor::App { member, app };
        let app = by(AppSessionId::new());
        let other = by(AppSessionId::new());
        let person = AuditActor::Member {
            member,
            agent: None,
        };

        assert!(Writer::System.check(&app).is_err());
        assert!(Writer::Ceremony.check(&app).is_err());
        assert!(Writer::Actor(person.clone()).check(&app).is_err());
        assert!(Writer::Actor(app.clone()).check(&person).is_err());
        assert!(Writer::Actor(app.clone()).check(&other).is_err());
        assert!(Writer::Actor(app.clone()).check(&app).is_ok());
    }
}
