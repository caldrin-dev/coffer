//! Credentials a provider has just given are stored, or given up at the provider.
//!
//! A public token or a setup token is spent once the provider has answered, so from the
//! exchange on the work runs in a task of its own ([`crate::tasks::Outliving`]): a person who
//! closes the tab doesn't stop it. The server waits for that work before it stops. The
//! credentials stay in memory, in values wiped when they are dropped.

use secrecy::SecretString;

use crate::sync::SyncError;
use crate::sync::engine::SyncService;
use crate::sync::provider::Provider;
use crate::tasks::run_apart;

/// Performs `storing`, which stores `credentials` and commits last. When it fails or panics,
/// nothing stored them: they are given up rather than left live at the provider.
pub(super) async fn store_or_give_up<T: Send + 'static>(
    provider: &dyn Provider,
    credentials: &SecretString,
    storing: impl Future<Output = Result<T, SyncError>> + Send + 'static,
) -> Result<T, SyncError> {
    let stored = match run_apart("storing credentials", storing).await {
        Ok(stored) => stored,
        Err(panicked) => Err(panicked.into()),
    };
    if stored.is_err()
        && let Err(disconnect) = provider.disconnect(credentials).await
    {
        tracing::warn!(
            provider = provider.kind().as_str(),
            error = ?disconnect,
            "could not give up credentials that were not stored"
        );
    }
    stored
}

impl SyncService {
    /// Waits until no connection is being added, reconnected or removed. The server calls it
    /// once it answers no more requests, before it stops.
    pub(crate) async fn connections_settled(&self) {
        self.outliving.finished().await;
    }
}
