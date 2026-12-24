//! Which server key the database goes with, and ending what only a lost one could check
//! (spec §8.3).

use jiff::Timestamp;
use sqlx::SqliteExecutor;

use crate::convert::corrupt;
use crate::{EndedAppSession, Store, StoreError, StoreTx};

/// What [`StoreTx::end_key_bound_access`] ended that still worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedAccess {
    pub sessions: usize,
    /// Each one, since each is audited by itself.
    pub app_sessions: Vec<EndedAppSession>,
    pub agent_tokens: usize,
    /// Setup, invite and re-enroll links.
    pub links: usize,
}

async fn fetch_check<'e>(
    executor: impl SqliteExecutor<'e>,
) -> Result<Option<[u8; 32]>, StoreError> {
    sqlx::query_scalar::<_, Vec<u8>>("SELECT check_value FROM server_key_check")
        .fetch_optional(executor)
        .await
        .map_err(StoreError::from_sqlx)?
        .map(|value| {
            value
                .try_into()
                .map_err(|_| corrupt("the server key check is not 32 bytes"))
        })
        .transpose()
}

impl Store {
    /// The check value of the server key this database goes with; `None` until one is
    /// recorded.
    ///
    /// # Errors
    ///
    /// Backend failures, or a stored value of the wrong length.
    pub async fn server_key_check(&self) -> Result<Option<[u8; 32]>, StoreError> {
        fetch_check(&self.pool).await
    }

    /// Make every later recording of a check value fail, so a test can prove that a key
    /// replacement that fails leaves nothing behind.
    ///
    /// # Errors
    ///
    /// Fails if no connection is available or the trigger cannot be created.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn inject_key_replacement_failure_for_tests(&self) -> Result<(), StoreError> {
        sqlx::query(
            "CREATE TRIGGER injected_key_replacement_failure BEFORE INSERT ON server_key_check \
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END",
        )
        .execute(&self.pool)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}

impl StoreTx {
    /// The check value as seen by this transaction; see [`Store::server_key_check`].
    ///
    /// # Errors
    ///
    /// Backend failures, or a stored value of the wrong length.
    pub async fn server_key_check(&mut self) -> Result<Option<[u8; 32]>, StoreError> {
        fetch_check(&mut *self.tx).await
    }

    /// Record the check value of the server key this database goes with from now on, in place
    /// of any other.
    ///
    /// # Errors
    ///
    /// Backend failures only.
    pub async fn record_server_key_check(
        &mut self,
        check: [u8; 32],
        at: Timestamp,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO server_key_check (id, check_value, recorded_at) VALUES (1, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET check_value = excluded.check_value, \
             recorded_at = excluded.recorded_at",
        )
        .bind(check.as_slice())
        .bind(at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Whether anything stored was made with a server key: a session, an agent token, a link,
    /// an idempotency key or sealed credentials, whether it still works or not. It tells a
    /// database that used a key before check values were recorded from an unused one.
    ///
    /// # Errors
    ///
    /// Backend failures only.
    pub async fn server_key_was_used(&mut self) -> Result<bool, StoreError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sessions) OR EXISTS (SELECT 1 FROM agent_tokens) \
             OR EXISTS (SELECT 1 FROM app_sessions) \
             OR EXISTS (SELECT 1 FROM invites) OR EXISTS (SELECT 1 FROM idempotency_keys) \
             OR EXISTS (SELECT 1 FROM connections WHERE credentials IS NOT NULL)",
        )
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)
    }

    /// End every session, app session, agent token and unused link, whose stored hashes only
    /// the lost key could match, and every app session still waiting for its code. What is
    /// answered is what still worked at `now`. Idempotency keys stay:
    /// one sent again is refused as reused, where forgetting it could create something twice,
    /// and they go after a day.
    ///
    /// # Errors
    ///
    /// Backend failures only.
    pub async fn end_key_bound_access(
        &mut self,
        now: Timestamp,
    ) -> Result<EndedAccess, StoreError> {
        let app_sessions = self.end_app_sessions(None, now).await?;
        let now = now.as_millisecond();
        let mut ended = [0; 3];
        for (count, sql) in ended.iter_mut().zip([
            "DELETE FROM sessions \
             RETURNING idle_expires_at > ?1 AND absolute_expires_at > ?1",
            "UPDATE agent_tokens SET revoked_at = ?1 WHERE revoked_at IS NULL \
             RETURNING expires_at IS NULL OR expires_at > ?1",
            "UPDATE invites SET revoked_at = ?1 WHERE used_at IS NULL AND revoked_at IS NULL \
             RETURNING expires_at > ?1",
        ]) {
            let worked: Vec<bool> = sqlx::query_scalar(sql)
                .bind(now)
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
            *count = worked.into_iter().filter(|worked| *worked).count();
        }
        let [sessions, agent_tokens, links] = ended;
        Ok(EndedAccess {
            sessions,
            app_sessions,
            agent_tokens,
            links,
        })
    }
}
