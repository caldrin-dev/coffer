//! The questions "has anything changed?" held until something does (app API design §5.2): how
//! many wait at once, and what ends a wait.
//!
//! A question that waits holds a place here and nothing else: no database connection, no turn
//! to write, and none of the places its credential's other requests need (`places.rs`). One
//! that finds no place is answered without waiting, never refused. The place comes back when
//! the question is dropped, whether it was answered or its client went away.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use coffer_store::{Bell, Credential};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until};

use crate::tasks::stopped;

/// Questions of one credential that wait at once: a phone needs one, and may leave a few behind
/// while its network changes.
const PER_CREDENTIAL: usize = 4;

/// Questions that wait at once, whoever asks.
const IN_ALL: usize = 32;

/// How long a question goes on waiting after a change, for those that come with it: a sync
/// commits many times in a row.
const SETTLING: Duration = Duration::from_secs(1);

/// How many questions of each credential wait: those with any, and no others.
type Waiting = Arc<Mutex<HashMap<Credential, usize>>>;

/// Counts that a panic can't leave half changed.
fn locked(waiting: &Waiting) -> MutexGuard<'_, HashMap<Credential, usize>> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The questions that wait.
#[derive(Debug)]
pub struct HeldQuestions {
    waiting: Waiting,
    closed: watch::Sender<bool>,
}

impl Default for HeldQuestions {
    fn default() -> Self {
        Self {
            waiting: Waiting::default(),
            closed: watch::Sender::new(false),
        }
    }
}

impl HeldQuestions {
    /// A place for one more question of `credential` to wait in, whose credential was found
    /// good. `None` when there is none, or the server is stopping.
    pub(crate) fn place(&self, credential: Credential) -> Option<HeldPlace> {
        if *self.closed.borrow() {
            return None;
        }
        let mut waiting = locked(&self.waiting);
        let own = waiting.get(&credential).copied().unwrap_or_default();
        if own >= PER_CREDENTIAL || waiting.values().sum::<usize>() >= IN_ALL {
            return None;
        }
        waiting.insert(credential, own + 1);
        Some(HeldPlace {
            waiting: Arc::clone(&self.waiting),
            credential,
            closed: self.closed.subscribe(),
        })
    }

    /// Ends every wait now, and lets none begin: the server is stopping.
    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
    }

    /// Ends every wait as a stop does, for a test without a listener.
    #[cfg(feature = "testkit")]
    pub fn close_for_tests(&self) {
        self.close();
    }

    /// How many questions wait now.
    #[cfg(feature = "testkit")]
    #[must_use]
    pub fn waiting(&self) -> usize {
        locked(&self.waiting).values().sum()
    }
}

/// The place of a question that waits, free again when it is dropped.
#[derive(Debug)]
pub(crate) struct HeldPlace {
    waiting: Waiting,
    credential: Credential,
    closed: watch::Receiver<bool>,
}

impl HeldPlace {
    /// Waits for `bell`, and says until when to wait for the changes that come with it: a second,
    /// never past `deadline`. `None` when the wait is over without it: `deadline` came, or the
    /// server is stopping.
    pub(crate) async fn rung(&mut self, bell: &mut Bell, deadline: Instant) -> Option<Instant> {
        tokio::select! {
            // The ends first, so that ring after ring can't put them off.
            biased;
            () = stopped(&mut self.closed) => None,
            () = sleep_until(deadline) => None,
            () = bell.rung() => Some(deadline.min(Instant::now() + SETTLING)),
        }
    }

    /// Waits until `settled`, or until the server is stopping.
    pub(crate) async fn settled(&mut self, settled: Instant) {
        tokio::select! {
            () = stopped(&mut self.closed) => {}
            () = sleep_until(settled) => {}
        }
    }
}

impl Drop for HeldPlace {
    fn drop(&mut self) {
        let mut waiting = locked(&self.waiting);
        if let Some(own) = waiting.get_mut(&self.credential) {
            *own -= 1;
            if *own == 0 {
                waiting.remove(&self.credential);
            }
        }
    }
}
