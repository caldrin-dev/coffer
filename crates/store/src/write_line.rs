//! The line every write transaction of this process waits in, before it takes a connection.
//! `SQLite` lets one writer in at a time, and one that waits for its lock holds a connection
//! while it does: enough of them would leave none for reading. Whoever waits here holds
//! nothing, and turns come in the order they were asked for, which `SQLite`'s own wait,
//! trying again now and then, doesn't promise.
//!
//! Another process isn't in this line. `SQLite`'s lock and [`BUSY_TIMEOUT`] stay behind it
//! for those, and only the one writer whose turn it is waits there.

#[cfg(any(test, feature = "testkit"))]
mod seen;

use std::future::{Future as _, poll_fn};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::busy::{Busy, Credential};
use crate::writer::Writer;
use crate::{BUSY_TIMEOUT, Store, StoreError, StoreTx};

#[cfg(any(test, feature = "testkit"))]
pub use seen::WaitingWriters;

/// The line. Clones are the same line.
#[derive(Debug, Clone)]
pub(crate) struct WriteLine {
    turns: Arc<Semaphore>,
    /// Who waits here, among the requests going on.
    pub(crate) busy: Busy,
    #[cfg(any(test, feature = "testkit"))]
    pub(crate) seen: seen::Seen,
}

/// The turn to write. Dropping it lets the next in line go.
#[derive(Debug)]
pub(crate) struct Turn {
    _permit: OwnedSemaphorePermit,
}

/// The wait for a turn ran out.
#[derive(Debug, thiserror::Error)]
#[error("no turn to write within {} s", .0.as_secs())]
struct NoTurn(Duration);

impl WriteLine {
    pub(crate) fn new() -> Self {
        Self {
            turns: Arc::new(Semaphore::new(1)),
            busy: Busy::default(),
            #[cfg(any(test, feature = "testkit"))]
            seen: seen::Seen::default(),
        }
    }

    /// Waits for a turn as long as for `SQLite`'s own lock, and fails as that wait does.
    pub(crate) async fn turn(&self) -> Result<Turn, StoreError> {
        self.asked_by(None).await
    }

    /// As [`WriteLine::turn`], for a request of `credential`, which counts as waiting meanwhile.
    pub(crate) async fn turn_for(&self, credential: Credential) -> Result<Turn, StoreError> {
        self.asked_by(Some(credential)).await
    }

    async fn asked_by(&self, credential: Option<Credential>) -> Result<Turn, StoreError> {
        self.turn_within(BUSY_TIMEOUT, credential)
            .await
            .ok_or_else(|| StoreError::DatabaseFault(Box::new(NoTurn(BUSY_TIMEOUT))))
    }

    async fn turn_within(&self, wait: Duration, credential: Option<Credential>) -> Option<Turn> {
        #[cfg(any(test, feature = "testkit"))]
        let _in_line = {
            let here = self.seen.in_line.enter();
            // After, so that whoever sees it asked for sees it in line until it has its turn.
            self.seen
                .asked
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            here
        };
        let mut turn = pin!(Arc::clone(&self.turns).acquire_owned());
        // The line is never closed, so the only way not to get a turn is to run out of time.
        let got = match poll_fn(|cx| Poll::Ready(turn.as_mut().poll(cx))).await {
            Poll::Ready(got) => got,
            // Only who isn't served at once is in line.
            Poll::Pending => {
                let _waits = self.busy.waits(credential);
                tokio::time::timeout(wait, turn).await.ok()?
            }
        };
        Some(Turn { _permit: got.ok()? })
    }
}

/// A turn to write that no transaction uses yet, from [`Store::write_turn_within`].
#[derive(Debug)]
pub struct WriteTurn {
    store: Store,
    turn: Turn,
}

impl Store {
    /// A turn to write, if it comes within `wait`, for a write that isn't worth a longer one.
    /// Waiting for it holds no connection.
    pub async fn write_turn_within(&self, wait: Duration) -> Option<WriteTurn> {
        let turn = self.write_line.turn_within(wait, None).await?;
        Some(WriteTurn {
            store: self.clone(),
            turn,
        })
    }
}

impl WriteTurn {
    /// Start the write transaction this turn is for, one of the server's own, as
    /// [`Store::begin`] does.
    ///
    /// # Errors
    ///
    /// Those of [`Store::begin`].
    pub async fn begin(self) -> Result<StoreTx, StoreError> {
        self.store.open_tx(self.turn, Writer::System).await
    }
}
