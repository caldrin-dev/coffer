//! Removing a connection and giving its credentials up at the provider.

use std::sync::Arc;

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::Actor;
use coffer_domain::ids::ConnectionId;
use coffer_domain::policy::{AccountLevel, Action, authorize};
use coffer_store::{ConnectionRecord, ConnectionStatus, ConnectionStatusChange};
use secrecy::SecretString;

use super::{CONNECTION_CHANGED, audit};
use crate::sync::SyncError;
use crate::sync::apply::retire;
use crate::sync::engine::{CONNECTION_REMOVED, SyncService, ensure_not_removed};
use crate::sync::provider::{Provider, ProviderError, ProviderKind};
use crate::vault::{SealedCredentials, VaultError};

const CANNOT_GIVE_UP: &str = "the provider keeps billing this connection until it is removed there, \
     and coffer cannot reach it: check the server's provider configuration and key, then retry";

impl SyncService {
    /// Gives up the connection's credentials at the provider, then erases
    /// them and marks the connection `removed`. Its provider accounts,
    /// accounts, bindings and what posted stay. Its open holds go as if the
    /// provider had withdrawn them, since nothing can report them again: a
    /// transaction only they fed is deleted, or kept and flagged
    /// `SourceRemoved` when a person did something with it. The balances kept for
    /// its unbound provider accounts go, since they can no longer be bound;
    /// no sync writes anything for it once the removal commits. Credentials that cannot be opened,
    /// a provider this server no longer offers, or a provider that already
    /// refuses them leave nothing to give up, and the removal goes ahead,
    /// unless the provider bills until removed: then it is a conflict.
    ///
    /// # Errors
    ///
    /// [`SyncError::Denied`] unless the actor may remove the connection and
    /// has write access to every account;
    /// [`SyncError::NotFound`] for an unknown connection;
    /// [`SyncError::Conflict`] for a removed one, or one reconnected while
    /// its credentials were given up (retry); [`SyncError::Provider`] when
    /// the provider fails to give up the credentials, with nothing changed;
    /// [`SyncError::Interrupted`] after a panic; storage failures.
    ///
    /// From the provider call on, the work goes on if the caller is dropped, so
    /// that what the provider gave up is removed here too.
    pub async fn remove_connection(
        self: &Arc<Self>,
        actor: &Actor,
        id: ConnectionId,
    ) -> Result<(), SyncError> {
        // First, so that nothing checked below grows old while waiting.
        let place = self.outliving.place().await;
        let actor = self.asking_now(actor).await?;
        authorize(&actor, Action::ManageConnections)?;
        self.authorize_every_account(&actor, AccountLevel::Write)
            .await?;
        let current = self.store.get_connection(id).await?;
        authorize(
            &actor,
            Action::RemoveConnection {
                owner: current.owner,
            },
        )?;
        if current.status == ConnectionStatus::Removed {
            return Err(SyncError::Conflict(CONNECTION_REMOVED));
        }
        let service = Arc::clone(self);
        let removing = async move {
            let given_up = service.disconnect(&current).await?;
            let saved = service.save_removal(&actor, &current).await;
            if given_up && saved.is_err() {
                // What the provider did stands, so someone has to know that the connection
                // still shown here is gone there.
                tracing::warn!(
                    connection = %id,
                    "the provider disconnected a connection, but its removal was not saved"
                );
            }
            saved
        };
        place
            .run("removing a connection", removing, async |_| {})
            .await?
    }

    /// Erases the credentials of `current` and marks it `removed`, unless the actor no
    /// longer holds or the connection changed since `current` was read.
    async fn save_removal(
        &self,
        actor: &Actor,
        current: &ConnectionRecord,
    ) -> Result<(), SyncError> {
        let id = current.id;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let before = ensure_not_removed(&mut tx, id).await?;
        if before.credentials != current.credentials {
            // Reconnected while the old credentials were given up: erasing
            // the new ones would leave them live at the provider.
            return Err(SyncError::Conflict(CONNECTION_CHANGED));
        }
        tx.set_connection_credentials(id, None).await?;
        tx.discard_kept_balances(id).await?;
        tx.update_connection_status(
            id,
            ConnectionStatusChange {
                status: ConnectionStatus::Removed,
                last_error: before.last_error,
                attempted_at: None,
                succeeded_at: None,
                at: now,
            },
        )
        .await?;
        audit(
            &mut tx,
            now,
            actor,
            "connection.remove",
            ("connection", id.to_string()),
            AuditChanges::new().change(
                "status",
                before.status.as_str(),
                ConnectionStatus::Removed.as_str(),
            ),
        )
        .await?;
        retire(&mut tx, now, id).await?;
        tx.commit().await?;
        tracing::info!(connection = %id, "connection removed");
        Ok(())
    }

    /// The provider `connection` uses and its credentials in clear, for the
    /// call that gives them up.
    fn reach(
        &self,
        connection: &ConnectionRecord,
        sealed: &[u8],
    ) -> Result<(Arc<dyn Provider>, SecretString), Unreachable> {
        let provider = self
            .provider_of(connection)
            .ok_or(Unreachable::NotOffered)?;
        let sealed = SealedCredentials::from(sealed.to_vec());
        let credentials = self
            .vault
            .open(connection.id, &sealed)
            .map_err(Unreachable::Unopenable)?;
        Ok((provider, credentials))
    }

    /// Whether `connection` holds sealed credentials of a provider that bills
    /// until told otherwise and they do not open under the server's key. A
    /// provider that is merely not offered does not count: its credentials
    /// still work once it is configured again.
    pub(super) fn token_cannot_be_opened(&self, connection: &ConnectionRecord) -> bool {
        connection.credentials.as_deref().is_some_and(|sealed| {
            bills_until_removed(connection)
                && !self
                    .vault
                    .can_open(connection.id, &SealedCredentials::from(sealed.to_vec()))
        })
    }

    /// Gives up `connection`'s credentials at its provider, opened only for
    /// the call. Answers whether the provider did so now.
    async fn disconnect(&self, connection: &ConnectionRecord) -> Result<bool, SyncError> {
        let Some(sealed) = &connection.credentials else {
            tracing::warn!(
                connection = %connection.id,
                "connection removed without disconnecting: it holds no credentials"
            );
            return Ok(false);
        };
        // A provider that bills until told otherwise must be told: its
        // credentials are the only way to, so they are kept until they work.
        let must_give_up = bills_until_removed(connection);
        let (provider, credentials) = match self.reach(connection, sealed) {
            Ok(reached) => reached,
            Err(unreachable) => {
                if must_give_up {
                    tracing::warn!(
                        connection = %connection.id,
                        error = ?unreachable,
                        "connection kept: coffer cannot give its credentials up"
                    );
                    return Err(SyncError::Conflict(CANNOT_GIVE_UP));
                }
                tracing::warn!(
                    connection = %connection.id,
                    error = ?unreachable,
                    "connection removed without disconnecting: {unreachable}"
                );
                return Ok(false);
            }
        };
        match provider.disconnect(&credentials).await {
            Ok(()) => Ok(true),
            // Credentials the provider refuses are already given up.
            Err(ProviderError::ReauthRequired) => {
                tracing::warn!(
                    connection = %connection.id,
                    "connection removed without disconnecting: the provider refused its credentials"
                );
                Ok(false)
            }
            Err(err) => {
                tracing::warn!(connection = %connection.id, error = ?err, "disconnect failed");
                Err(SyncError::Provider(err))
            }
        }
    }
}

/// Why a connection's credentials cannot be given up at its provider.
#[derive(Debug, thiserror::Error)]
enum Unreachable {
    #[error("its provider is not offered")]
    NotOffered,
    #[error("its credentials cannot be opened")]
    Unopenable(#[source] VaultError),
}

/// Whether the connection's provider bills it until it is removed there.
fn bills_until_removed(connection: &ConnectionRecord) -> bool {
    connection
        .provider
        .parse::<ProviderKind>()
        .is_ok_and(ProviderKind::bills_until_removed)
}
