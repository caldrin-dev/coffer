//! The questions "has anything changed?" held until something does (app API design §5.2): how
//! many wait at once, and what ends a wait.
//!
//! A question that waits holds a place here and nothing else: no database connection, no turn
//! to write, and none of the places its credential's other requests need (`places.rs`). Those
//! it takes whenever it reads, as any read does, and gives back before it waits
//! (`http/api/changes.rs`). One that finds no place here is answered without waiting. The place
//! comes back when the question is dropped, whether it was answered or its client went away.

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

/// Who waits, and whether anyone still may: under one lock, so that none begins to wait once
/// the server is stopping.
#[derive(Debug)]
struct Waiting {
    /// How many questions of each credential wait: those with any, and no others.
    by_credential: HashMap<Credential, usize>,
    closed: watch::Sender<bool>,
    /// How many of them are in their last second.
    #[cfg(feature = "testkit")]
    settling: usize,
}

type Shared = Arc<Mutex<Waiting>>;

/// Counts that a panic can't leave half changed.
fn locked(waiting: &Shared) -> MutexGuard<'_, Waiting> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The questions that wait.
#[derive(Debug)]
pub struct HeldQuestions(Shared);

impl Default for HeldQuestions {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Waiting {
            by_credential: HashMap::new(),
            closed: watch::Sender::new(false),
            #[cfg(feature = "testkit")]
            settling: 0,
        })))
    }
}

impl HeldQuestions {
    /// A place for one more question of `credential` to wait in, whose credential was found
    /// good. `None` when there is none, or the server is stopping.
    pub(crate) fn place(&self, credential: Credential) -> Option<HeldPlace> {
        let mut waiting = locked(&self.0);
        if *waiting.closed.borrow() {
            return None;
        }
        let counts = &mut waiting.by_credential;
        let own = counts.get(&credential).copied().unwrap_or_default();
        if own >= PER_CREDENTIAL || counts.values().sum::<usize>() >= IN_ALL {
            return None;
        }
        counts.insert(credential, own + 1);
        Some(HeldPlace {
            waiting: Arc::clone(&self.0),
            credential,
            closed: waiting.closed.subscribe(),
        })
    }

    /// Ends every wait now, and lets none begin: the server is stopping.
    pub(crate) fn close(&self) {
        locked(&self.0).closed.send_replace(true);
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
        locked(&self.0).by_credential.values().sum()
    }

    /// How many of them heard a change and wait for those that come with it.
    #[cfg(feature = "testkit")]
    #[must_use]
    pub fn settling(&self) -> usize {
        locked(&self.0).settling
    }
}

/// The place of a question that waits, free again when it is dropped.
#[derive(Debug)]
pub(crate) struct HeldPlace {
    waiting: Shared,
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
        #[cfg(feature = "testkit")]
        let _seen = Settling::of(&self.waiting);
        tokio::select! {
            () = stopped(&mut self.closed) => {}
            () = sleep_until(settled) => {}
        }
    }
}

impl Drop for HeldPlace {
    fn drop(&mut self) {
        let counts = &mut locked(&self.waiting).by_credential;
        if let Some(own) = counts.get_mut(&self.credential) {
            *own -= 1;
            if *own == 0 {
                counts.remove(&self.credential);
            }
        }
    }
}

/// Counts a question among [`HeldQuestions::settling`] until it is dropped.
#[cfg(feature = "testkit")]
struct Settling(Shared);

#[cfg(feature = "testkit")]
impl Settling {
    fn of(waiting: &Shared) -> Self {
        locked(waiting).settling += 1;
        Self(Arc::clone(waiting))
    }
}

#[cfg(feature = "testkit")]
impl Drop for Settling {
    fn drop(&mut self) {
        locked(&self.0).settling -= 1;
    }
}
