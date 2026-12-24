//! How many requests each credential has going at once, how many of those wait for their turn to
//! write, and how long that line gets. It is here because only the store knows who waits: the
//! server says when a request begins and ends.
//!
//! It counts and refuses nothing. It holds a credential's id and numbers, never what was asked.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::{AgentTokenId, AppSessionId, SessionId};
use tokio::time::Instant;

use crate::Store;

/// Levels are told apart up to here: far more than one credential should have at once.
const LEVELS: usize = 65;

/// What a request proved who it is with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Credential {
    Session(SessionId),
    App(AppSessionId),
    Agent(AgentTokenId),
}

impl From<&Via> for Credential {
    fn from(via: &Via) -> Self {
        match *via {
            Via::Session(session) => Self::Session(session),
            Via::App(app) => Self::App(app),
            Via::Agent { token, .. } => Self::Agent(token),
        }
    }
}

/// How many there were at once, over the time the credential had any request going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtOnce {
    pub peak: usize,
    /// The number for at least half of that time: the median over time.
    pub usual: usize,
}

/// One credential's requests since the last [`Store::take_busiest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyCredential {
    pub credential: Credential,
    pub requests: u64,
    /// Requests that don't wait for a turn to write.
    pub running: AtOnce,
    /// Requests that do.
    pub waiting: AtOnce,
}

/// How busy the store has been since the last [`Store::take_busiest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busiest {
    pub credentials: Vec<BusyCredential>,
    /// The most writers in line at once, the server's own included.
    pub writers_in_line: usize,
    /// The longest one of them waited, whether its turn came or not.
    pub longest_wait: Duration,
    /// Database connections open now. One is opened only when every other is in use and is
    /// kept for minutes, so this is how many were lately needed at once.
    pub connections: u32,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Busy(Arc<Mutex<Counts>>);

#[derive(Debug, Default)]
struct Counts {
    credentials: HashMap<Credential, Requests>,
    in_line: usize,
    most_in_line: usize,
    longest_wait: Duration,
}

#[derive(Debug)]
struct Requests {
    begun: u64,
    going: usize,
    waiting: usize,
    since: Instant,
    running_seen: Seen,
    waiting_seen: Seen,
}

#[derive(Debug)]
struct Seen {
    peak: usize,
    time_at: [Duration; LEVELS],
}

impl Seen {
    fn starting_at(level: usize) -> Self {
        Self {
            peak: level,
            time_at: [Duration::ZERO; LEVELS],
        }
    }

    fn stayed(&mut self, level: usize, time: Duration) {
        self.time_at[level.min(LEVELS - 1)] += time;
    }

    fn at_once(&self) -> AtOnce {
        let half = self.time_at.iter().sum::<Duration>() / 2;
        let mut so_far = Duration::ZERO;
        let usual = self.time_at.iter().position(|time| {
            so_far += *time;
            so_far >= half && !time.is_zero()
        });
        AtOnce {
            peak: self.peak,
            // No time passed at all: the peak is all there is to say.
            usual: usual.unwrap_or(self.peak),
        }
    }
}

impl Requests {
    fn new(going: usize, waiting: usize, now: Instant) -> Self {
        Self {
            begun: 0,
            going,
            waiting,
            since: now,
            running_seen: Seen::starting_at(going.saturating_sub(waiting)),
            waiting_seen: Seen::starting_at(waiting),
        }
    }

    // Work can go on, and wait, after its request went away.
    fn running(&self) -> usize {
        self.going.saturating_sub(self.waiting)
    }

    /// Counts the time spent as it was until `now`.
    fn settle(&mut self, now: Instant) {
        if self.going > 0 {
            let time = now.duration_since(self.since);
            self.running_seen.stayed(self.running(), time);
            self.waiting_seen.stayed(self.waiting, time);
        }
        self.since = now;
    }

    fn change(&mut self, now: Instant, change: impl FnOnce(&mut Self)) {
        self.settle(now);
        change(self);
        self.running_seen.peak = self.running_seen.peak.max(self.running());
        self.waiting_seen.peak = self.waiting_seen.peak.max(self.waiting);
    }
}

impl Busy {
    fn with<T>(&self, work: impl FnOnce(&mut Counts) -> T) -> T {
        // Numbers for a log: ones a panic left half changed are no reason for another.
        work(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn change(&self, credential: Credential, change: impl FnOnce(&mut Requests)) {
        let now = Instant::now();
        self.with(|counts| {
            counts
                .credentials
                .entry(credential)
                .or_insert_with(|| Requests::new(0, 0, now))
                .change(now, change);
        });
    }

    fn begin(&self, credential: Credential) -> Going {
        self.change(credential, |requests| {
            requests.begun += 1;
            requests.going += 1;
        });
        Going {
            busy: self.clone(),
            credential,
        }
    }

    /// Counts a writer in line until the answer is dropped.
    pub(crate) fn waits(&self, credential: Option<Credential>) -> InLine {
        let now = Instant::now();
        // A credential none of whose requests is counted isn't counted as waiting either.
        let credential = self.with(|counts| {
            counts.in_line += 1;
            counts.most_in_line = counts.most_in_line.max(counts.in_line);
            let credential = credential?;
            let requests = counts.credentials.get_mut(&credential)?;
            requests.change(now, |requests| requests.waiting += 1);
            Some(credential)
        });
        InLine {
            busy: self.clone(),
            credential,
            since: Instant::now(),
        }
    }

    fn take(&self, connections: u32) -> Busiest {
        let now = Instant::now();
        self.with(|counts| {
            let mut credentials = Vec::with_capacity(counts.credentials.len());
            counts.credentials.retain(|credential, requests| {
                requests.settle(now);
                credentials.push(BusyCredential {
                    credential: *credential,
                    requests: requests.begun,
                    running: requests.running_seen.at_once(),
                    waiting: requests.waiting_seen.at_once(),
                });
                *requests = Requests::new(requests.going, requests.waiting, now);
                requests.going > 0 || requests.waiting > 0
            });
            let busiest = Busiest {
                credentials,
                writers_in_line: counts.most_in_line,
                longest_wait: counts.longest_wait,
                connections,
            };
            counts.most_in_line = counts.in_line;
            counts.longest_wait = Duration::ZERO;
            busiest
        })
    }
}

/// A request that is going on, until it is dropped.
#[derive(Debug)]
pub struct Going {
    busy: Busy,
    credential: Credential,
}

impl Drop for Going {
    fn drop(&mut self) {
        self.busy
            .change(self.credential, |requests| requests.going -= 1);
    }
}

/// A writer in line, until it is dropped.
#[derive(Debug)]
pub(crate) struct InLine {
    busy: Busy,
    credential: Option<Credential>,
    since: Instant,
}

impl Drop for InLine {
    fn drop(&mut self) {
        let waited = self.since.elapsed();
        self.busy.with(|counts| {
            counts.in_line -= 1;
            counts.longest_wait = counts.longest_wait.max(waited);
        });
        if let Some(credential) = self.credential {
            self.busy
                .change(credential, |requests| requests.waiting -= 1);
        }
    }
}

impl Store {
    /// Counts a request of `actor` among those going on, until the answer is dropped.
    #[must_use]
    pub fn request_of(&self, actor: &Actor) -> Going {
        self.write_line.busy.begin(Credential::from(&actor.via))
    }

    /// How busy it has been since this was last asked. Credentials with nothing going on are
    /// then forgotten.
    #[must_use]
    pub fn take_busiest(&self) -> Busiest {
        self.write_line.busy.take(self.pool.size())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> Credential {
        Credential::Agent(AgentTokenId::new())
    }

    async fn pass(millis: u64) {
        tokio::time::advance(Duration::from_millis(millis)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_peak_is_the_most_at_once_and_the_usual_what_lasted() {
        let (busy, one) = (Busy::default(), token());
        let first = busy.begin(one);
        pass(900).await;
        let more = [busy.begin(one), busy.begin(one)];
        pass(100).await;
        drop(more);
        drop(first);
        // Doing nothing isn't part of what is usual.
        pass(60_000).await;

        let seen = busy.take(1).credentials;
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].requests, 3);
        assert_eq!(seen[0].running, AtOnce { peak: 3, usual: 1 });
        assert_eq!(seen[0].waiting, AtOnce { peak: 0, usual: 0 });
    }

    #[tokio::test(start_paused = true)]
    async fn who_waits_to_write_is_not_running() {
        let (busy, one, other) = (Busy::default(), token(), token());
        let _requests = [busy.begin(one), busy.begin(one), busy.begin(other)];
        let (line, server) = (busy.waits(Some(one)), busy.waits(None));
        pass(200).await;
        drop((line, server));

        let seen = busy.take(1);
        assert_eq!(
            (seen.writers_in_line, seen.longest_wait.as_millis()),
            (2, 200)
        );
        let of = |credential| {
            let found = seen
                .credentials
                .iter()
                .find(|one| one.credential == credential);
            let found = found.unwrap();
            (found.running, found.waiting)
        };
        // Two ran until one of them waited, and again once its turn came.
        assert_eq!(of(one).0, AtOnce { peak: 2, usual: 1 });
        assert_eq!(of(one).1, AtOnce { peak: 1, usual: 1 });
        assert_eq!(of(other).1, AtOnce { peak: 0, usual: 0 });
    }

    #[tokio::test(start_paused = true)]
    async fn taking_starts_again_from_what_still_goes_on() {
        let (busy, one, other) = (Busy::default(), token(), token());
        let still = [busy.begin(one), busy.begin(one)];
        drop(busy.begin(other));
        assert_eq!(busy.take(1).credentials.len(), 2);

        pass(10).await;
        let seen = busy.take(1).credentials;
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].requests, seen[0].running.peak), (0, 2));

        drop(still);
        let _ = busy.take(1);
        assert_eq!(busy.take(1).credentials, []);
    }
}
