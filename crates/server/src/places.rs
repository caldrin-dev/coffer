//! The places requests run in (limits spec §3): so many for each credential, so many reports for
//! everyone. One credential's flood then waits for itself, and the others don't feel it.
//!
//! A request takes an [`Entry`] once its credential is found good, or is refused at once: that
//! bounds what a credential can have waiting. Then it waits for what its class [`Needs`], always
//! in the same order, so no two requests can wait for each other, and all of it against one
//! deadline. The [`Held`] it gets gives everything back when it is dropped.
//!
//! What a request holds goes along with its work: [`holding`] keeps it in the task the work runs
//! in, and `carried` takes it over to a task started there. So a place comes back when the work
//! has really stopped, not when its client leaves.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::available_parallelism;
use std::time::Duration;

use coffer_domain::identity::Actor;
use coffer_store::Credential;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout_at};

mod statements;

pub use self::statements::StatementPlace;
use self::statements::Statements;

/// How long a request waits in all, from when its body has arrived, less what it waited for a
/// [`StatementPlace`] before that. A write behind a sync may wait 15 s for the lock, and the
/// credential's next write waits for that one.
pub const WAIT: Duration = Duration::from_secs(25);

/// How many places there are. Normal use needs 7 of a credential's running places at most
/// (measured, limits spec §8), so it never waits for one.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Requests of a credential that run at once.
    pub running: usize,
    /// Requests of a credential that run or wait.
    pub entries: usize,
    /// Reports worked out at once, whoever asked.
    pub reports: usize,
    pub wait: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        let processors = available_parallelism().map_or(1, usize::from);
        Self {
            running: 8,
            entries: 32,
            reports: reports_on(processors),
            wait: WAIT,
        }
    }
}

/// Two at least, or one slow report would hold up everyone's.
fn reports_on(processors: usize) -> usize {
    processors.saturating_sub(1).clamp(2, 3)
}

impl Limits {
    /// The reports one credential works out at once: never all there may be, unless that is one.
    fn report_share(&self) -> usize {
        self.reports.saturating_sub(1).max(1)
    }
}

/// What a request takes besides its entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Needs {
    /// The credential's one turn to write.
    pub turn: bool,
    /// A share of the credential's reports, and one of everyone's places.
    pub report: bool,
    pub running: bool,
}

impl Needs {
    pub const NOTHING: Self = Self {
        turn: false,
        report: false,
        running: false,
    };
}

/// Why a request didn't run. Nothing was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// The credential has as many requests as it may.
    TooMany,
    /// No place came free in time.
    NoPlace,
    /// The request's body didn't arrive in time.
    LateBody,
}

/// How many requests were refused since the last [`Places::take_refused`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub too_many: u64,
    pub no_place: u64,
    pub late_body: u64,
    /// The credential refused most, and how often.
    pub most: Option<(Credential, u64)>,
}

/// Every place there is.
#[derive(Debug)]
pub struct Places {
    limits: Limits,
    reports: Arc<Semaphore>,
    statements: Statements,
    /// Those of the credentials with a request running or waiting, and no others.
    shares: Mutex<HashMap<Credential, Entered>>,
    refused: Mutex<HashMap<(Credential, Refusal), u64>>,
}

#[derive(Debug)]
struct Entered {
    entries: usize,
    share: Arc<Share>,
}

/// One credential's places.
#[derive(Debug)]
struct Share {
    turn: Arc<Semaphore>,
    reports: Arc<Semaphore>,
    running: Arc<Semaphore>,
}

impl Default for Places {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

/// Counts that a panic can't leave half changed.
fn locked<T>(counts: &Mutex<T>) -> MutexGuard<'_, T> {
    counts.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Places {
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            reports: Arc::new(Semaphore::new(limits.reports)),
            statements: Statements::default(),
            shares: Mutex::default(),
            refused: Mutex::default(),
        }
    }

    /// How many requests a credential may have at once, those that wait included.
    pub(crate) fn entries(&self) -> usize {
        self.limits.entries
    }

    /// Lets one more request of `credential` in. Only for one found good: a stranger must not
    /// have a record here.
    ///
    /// # Errors
    ///
    /// [`Refusal::TooMany`], at once.
    pub fn enter(self: &Arc<Self>, credential: Credential) -> Result<Arc<Entry>, Refusal> {
        let share = {
            let mut shares = locked(&self.shares);
            let entered = shares.entry(credential).or_insert_with(|| Entered {
                entries: 0,
                share: Arc::new(Share {
                    turn: Arc::new(Semaphore::new(1)),
                    reports: Arc::new(Semaphore::new(self.limits.report_share())),
                    running: Arc::new(Semaphore::new(self.limits.running)),
                }),
            });
            if entered.entries < self.limits.entries {
                entered.entries += 1;
                Some(Arc::clone(&entered.share))
            } else {
                None
            }
        };
        let Some(share) = share else {
            self.refuse(credential, Refusal::TooMany);
            return Err(Refusal::TooMany);
        };
        Ok(Arc::new(Entry {
            places: Arc::clone(self),
            credential,
            share,
            waited: OnceLock::new(),
            deadline: OnceLock::new(),
        }))
    }

    fn refuse(&self, credential: Credential, refusal: Refusal) {
        *locked(&self.refused)
            .entry((credential, refusal))
            .or_default() += 1;
    }

    /// How many requests were refused since this was last asked, if any was.
    #[must_use]
    pub fn take_refused(&self) -> Option<Refused> {
        let refused = std::mem::take(&mut *locked(&self.refused));
        if refused.is_empty() {
            return None;
        }
        let mut by_credential: HashMap<Credential, u64> = HashMap::new();
        for ((credential, _), times) in &refused {
            *by_credential.entry(*credential).or_default() += times;
        }
        let of = |kind| {
            let same = refused.iter().filter(|((_, refusal), _)| *refusal == kind);
            same.map(|(_, times)| times).sum()
        };
        Some(Refused {
            too_many: of(Refusal::TooMany),
            no_place: of(Refusal::NoPlace),
            late_body: of(Refusal::LateBody),
            most: by_credential.into_iter().max_by_key(|(_, times)| *times),
        })
    }

    /// How many credentials have a request running or waiting.
    #[cfg(feature = "testkit")]
    pub fn credentials(&self) -> usize {
        locked(&self.shares).len()
    }

    /// How many requests of `credential` run or wait.
    #[cfg(feature = "testkit")]
    pub fn entered(&self, credential: Credential) -> usize {
        let shares = locked(&self.shares);
        shares.get(&credential).map_or(0, |entered| entered.entries)
    }

    /// How many more reports could be worked out now.
    #[cfg(feature = "testkit")]
    pub fn free_reports(&self) -> usize {
        self.reports.available_permits()
    }

    /// How many more requests could work on statements now.
    #[cfg(feature = "testkit")]
    pub fn free_statement_places(&self) -> usize {
        self.statements.free()
    }

    /// How many requests have `member`'s place to work on statements or wait for it.
    #[cfg(feature = "testkit")]
    pub fn asking_for_statements(&self, member: coffer_domain::ids::MemberId) -> usize {
        self.statements.asking(member)
    }
}

/// A request let in, until it and the work it started are over.
#[derive(Debug)]
pub struct Entry {
    places: Arc<Places>,
    credential: Credential,
    share: Arc<Share>,
    /// How long it waited for a [`StatementPlace`], before its body. Set once, if it asked.
    waited: OnceLock<Duration>,
    /// Until when the request may wait, for places of every other kind. Set once.
    deadline: OnceLock<Instant>,
}

impl Entry {
    /// The request's body has arrived: its time to wait begins now, if it hasn't yet.
    pub(crate) fn body_arrived(&self) {
        self.deadline();
    }

    fn deadline(&self) -> Instant {
        let from_now = || {
            let waited = self.waited.get().copied().unwrap_or_default();
            Instant::now() + self.places.limits.wait.saturating_sub(waited)
        };
        *self.deadline.get_or_init(from_now)
    }

    /// Waits for what a request `needs`, first come first served, until its deadline. Dropped
    /// before it answers, it gives back what it had.
    ///
    /// # Errors
    ///
    /// [`Refusal::NoPlace`] when it isn't free in time.
    pub async fn hold(self: Arc<Self>, needs: Needs) -> Result<Held, Refusal> {
        let deadline = self.deadline();
        let share = &self.share;
        // Whoever has one of these waits only for those after it.
        let taking = async {
            Some(Held {
                turn: taken(needs.turn, &share.turn).await?,
                share: taken(needs.report, &share.reports).await?,
                running: taken(needs.running, &share.running).await?,
                report: taken(needs.report, &self.places.reports).await?,
                statement: None,
                deadline,
                entry: Arc::clone(&self),
            })
        };
        if let Some(Some(held)) = before(deadline, taking).await {
            Ok(held)
        } else {
            self.refuse(Refusal::NoPlace);
            Err(Refusal::NoPlace)
        }
    }

    /// Counts a refusal of this request for the log.
    pub(crate) fn refuse(&self, refusal: Refusal) {
        self.places.refuse(self.credential, refusal);
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut shares = locked(&self.places.shares);
        if let Some(entered) = shares.get_mut(&self.credential) {
            entered.entries -= 1;
            if entered.entries == 0 {
                shares.remove(&self.credential);
            }
        }
    }
}

/// What `taking` a place gives, if it does before `deadline`. The clock is read again after it:
/// `tokio` looks at a place before the time, so one that came free too late would still be taken
/// by who was looked at late.
pub(crate) async fn before<F: Future>(deadline: Instant, taking: F) -> Option<F::Output> {
    let taken = timeout_at(deadline, taking).await.ok()?;
    (Instant::now() < deadline).then_some(taken)
}

/// `Some` with what was asked for, once it is free. `None` never happens: nothing closes them.
async fn taken(needed: bool, places: &Arc<Semaphore>) -> Option<Option<OwnedSemaphorePermit>> {
    if !needed {
        return Some(None);
    }
    Arc::clone(places).acquire_owned().await.ok().map(Some)
}

/// What a request holds while its work goes on. Dropping it gives everything back, the entry
/// last, so that a credential without a record holds nothing.
#[derive(Debug)]
#[expect(dead_code, reason = "the permits are held, never read")]
pub struct Held {
    report: Option<OwnedSemaphorePermit>,
    running: Option<OwnedSemaphorePermit>,
    share: Option<OwnedSemaphorePermit>,
    turn: Option<OwnedSemaphorePermit>,
    statement: Option<StatementPlace>,
    deadline: Instant,
    entry: Arc<Entry>,
}

impl Held {
    /// This, and `place`, which the request took before.
    pub(crate) fn and(self, place: Option<StatementPlace>) -> Self {
        Self {
            statement: place,
            ..self
        }
    }
}

tokio::task_local! {
    /// What the request this task works for holds.
    static HELD: Arc<Held>;
}

/// `work`, holding `held` until it ends or is dropped.
pub fn holding<F: Future>(held: Held, work: F) -> impl Future<Output = F::Output> {
    HELD.scope(Arc::new(held), work)
}

/// `work`, to run in a task of its own, holding what the request that starts it holds.
pub(crate) fn carried<F: Future>(work: F) -> impl Future<Output = F::Output> {
    kept().during(work)
}

/// What the request this work is for holds, if a request asked for it: kept by what may have to
/// start more work once it is dropped, wherever that is.
pub(crate) fn kept() -> Kept {
    Kept(HELD.try_with(Arc::clone).ok())
}

/// See [`kept`].
#[derive(Debug, Clone)]
pub(crate) struct Kept(Option<Arc<Held>>);

impl Kept {
    /// `work`, holding this until it ends or is dropped.
    pub(crate) async fn during<F: Future>(self, work: F) -> F::Output {
        match self.0 {
            Some(held) => HELD.scope(held, work).await,
            None => work.await,
        }
    }
}

/// Until when the request this work is for may wait for a place of another kind: its one
/// deadline. `None` when no request asked for the work.
pub(crate) fn deadline() -> Option<Instant> {
    HELD.try_with(|held| held.deadline).ok()
}

/// Counts that the request this work is for found no place of another kind in time.
pub(crate) fn no_place() {
    // An error means that no request asked for it.
    let _ = HELD.try_with(|held| held.entry.refuse(Refusal::NoPlace));
}

/// The credential of `actor`'s requests.
pub(crate) fn credential_of(actor: &Actor) -> Credential {
    Credential::from(&actor.via)
}

#[cfg(test)]
#[path = "places/tests.rs"]
mod tests;
