//! Credentials a provider has just given are stored, or given up at the provider.
//!
//! A public token or a setup token is spent once the provider has answered, so from the
//! exchange on the work runs in a task of its own ([`crate::tasks::Outliving`]): a person who
//! closes the tab doesn't stop it. The server waits for that work before it stops. The
//! credentials stay in memory, in values wiped when they are dropped.

use secrecy::SecretString;

use crate::sync::SyncError;
use crate::sync::engine::SyncService;
use crate::sync::provider::{ConnectInput, Provider};
use crate::tasks::{Outliving, Place, run_apart};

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

/// The places to change a connection in. Claiming setup tokens has its own: an agent can send
/// any number of them, and a bridge slow to answer would otherwise hold up what stops a bank
/// from billing. The rest needs a connection or a person at Plaid's login.
#[derive(Debug, Default)]
pub(in crate::sync) struct ConnectionPlaces {
    claiming: Outliving,
    others: Outliving,
}

impl ConnectionPlaces {
    /// Where a change that sends `input` to its provider goes on, or one that sends none.
    pub(super) fn for_input(&self, input: Option<&ConnectInput>) -> &Outliving {
        match input {
            Some(ConnectInput::SimpleFinSetupToken(_)) => &self.claiming,
            Some(ConnectInput::PlaidPublicToken(_)) | None => &self.others,
        }
    }
}

/// Waits for one of `places` for a change that `check` allows, and answers what it read. It
/// is asked before, so that nobody waits, or holds others up, for what is refused, and again
/// after, since access may have ended meanwhile.
pub(super) async fn admitted<T>(
    places: &Outliving,
    check: impl AsyncFn() -> Result<T, SyncError>,
) -> Result<(Place, T), SyncError> {
    check().await?;
    let place = places.place().await.ok_or(SyncError::Busy)?;
    Ok((place, check().await?))
}

impl SyncService {
    /// Lets no change of a connection start any more, those that wait for a place included.
    /// The server calls it as soon as it is told to stop.
    pub(crate) fn close_connection_places(&self) {
        self.places.claiming.close();
        self.places.others.close();
    }

    /// Waits until no connection is being added, reconnected or removed. The server calls it
    /// once it answers no more requests, before it stops.
    pub(crate) async fn connections_settled(&self) {
        self.places.claiming.finished().await;
        self.places.others.finished().await;
    }
}
