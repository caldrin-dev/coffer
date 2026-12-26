//! What agents' tokens did, read from the audit log (app API design §7.5).

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::{AgentTokenId, MemberId};
use futures_util::TryStreamExt as _;
use jiff::Timestamp;
use sqlx::{QueryBuilder, Row as _, Sqlite};

use crate::audit::{first_millisecond_from, stored_changes};
use crate::convert::{parsed, text};
use crate::{StoreError, StoreTx};

/// How many entries of one action a token has in a period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEntries {
    pub agent: AgentTokenId,
    /// The name its member gave it, which no token ever changes.
    pub name: String,
    /// Whose it is.
    pub member: MemberId,
    pub action: String,
    pub entries: u64,
}

impl StoreTx {
    /// How many entries each token has of each action, at or after `from` and before `to`. A token
    /// is never deleted, so one revoked since is among them.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn entries_of_agents(
        &mut self,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<AgentEntries>, StoreError> {
        // The `+` keeps the index of the tokens out of it, which would read every entry a token ever
        // made: the period's index reads only the period.
        let rows = sqlx::query(
            "SELECT agent_tokens.id, agent_tokens.name, agent_tokens.member_id, done.action, \
                    done.entries \
             FROM (SELECT actor_agent_id, action, count(*) AS entries FROM audit_events \
                   WHERE at >= ? AND at < ? AND +actor_agent_id IS NOT NULL \
                   GROUP BY actor_agent_id, action) AS done \
             JOIN agent_tokens ON agent_tokens.id = done.actor_agent_id \
             ORDER BY agent_tokens.id, done.action",
        )
        .bind(first_millisecond_from(from))
        .bind(first_millisecond_from(to))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter()
            .map(|row| {
                let entries: i64 = row.try_get("entries").map_err(StoreError::from_sqlx)?;
                Ok(AgentEntries {
                    agent: parsed(row, "id")?,
                    name: text(row, "name")?,
                    member: parsed(row, "member_id")?,
                    action: text(row, "action")?,
                    entries: u64::try_from(entries).map_err(StoreError::backend)?,
                })
            })
            .collect()
    }

    /// Hands `each` the token, the action and the changes of every entry of one of `actions` that a
    /// token has, at or after `from` and before `to`. It holds one at a time, however many there are.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn each_change_of_agents(
        &mut self,
        (from, to): (Timestamp, Timestamp),
        actions: impl Iterator<Item = &str>,
        mut each: impl FnMut(AgentTokenId, &str, &AuditChanges),
    ) -> Result<(), StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT actor_agent_id, action, changes_json, changes_version FROM audit_events \
             WHERE +actor_agent_id IS NOT NULL AND at >= ",
        );
        query
            .push_bind(first_millisecond_from(from))
            .push(" AND at < ")
            .push_bind(first_millisecond_from(to))
            .push(" AND action IN (");
        let mut listed = query.separated(", ");
        for action in actions {
            listed.push_bind(action.to_owned());
        }
        query.push(")");
        let mut rows = query.build().fetch(&mut *self.tx);
        while let Some(row) = rows.try_next().await.map_err(StoreError::from_sqlx)? {
            let action = text(&row, "action")?;
            each(
                parsed(&row, "actor_agent_id")?,
                &action,
                &stored_changes(&row)?,
            );
        }
        Ok(())
    }
}
