//! The places that card statements are worked on in. A request that reads a file, or works out
//! what an import or an undo would do, takes one before its body is read and before any other
//! place: so what waits keeps no report from anybody, and at most two files are in memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coffer_domain::ids::MemberId;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use super::{Entry, Refusal, before, locked};

/// Requests that work on statements at once, whoever asked.
const IN_ALL: usize = 2;

/// Those of one member, whatever they are signed in with: never all there may be.
const OF_ONE_MEMBER: usize = 1;

/// How long a request waits for its place, or as long as it may wait in all if that is less.
const STATEMENT_WAIT: Duration = Duration::from_secs(10);

/// The places there are.
#[derive(Debug)]
pub(super) struct Statements {
    all: Arc<Semaphore>,
    /// Of each member who ever asked, so never more than there are members.
    members: Mutex<HashMap<MemberId, Arc<Semaphore>>>,
}

impl Default for Statements {
    fn default() -> Self {
        Self {
            all: Arc::new(Semaphore::new(IN_ALL)),
            members: Mutex::default(),
        }
    }
}

impl Statements {
    /// `None` never happens: nothing closes them.
    async fn taken(&self, member: MemberId) -> Option<StatementPlace> {
        let own = {
            let mut members = locked(&self.members);
            let own = members.entry(member);
            Arc::clone(own.or_insert_with(|| Arc::new(Semaphore::new(OF_ONE_MEMBER))))
        };
        // The member's own first, so that one who waits for it keeps nobody else out.
        let own = own.acquire_owned().await.ok()?;
        let all = Arc::clone(&self.all).acquire_owned().await.ok()?;
        Some(StatementPlace { all, own })
    }

    #[cfg(feature = "testkit")]
    pub(super) fn free(&self) -> usize {
        self.all.available_permits()
    }

    #[cfg(feature = "testkit")]
    pub(super) fn asking(&self, member: MemberId) -> usize {
        let members = locked(&self.members);
        // Each request holds the semaphore from when it asks until its place is given back.
        members
            .get(&member)
            .map_or(0, |own| Arc::strong_count(own) - 1)
    }
}

/// The place of one request, free again when it is dropped.
#[derive(Debug)]
#[expect(dead_code, reason = "the permits are held, never read")]
pub struct StatementPlace {
    all: OwnedSemaphorePermit,
    own: OwnedSemaphorePermit,
}

impl Entry {
    /// Waits for `member`'s place to work on a statement, first come first served. Asked for
    /// before the request's body is read; what it waits here is taken off what it may wait for
    /// its other places.
    ///
    /// # Errors
    ///
    /// [`Refusal::NoPlace`] when none is free in time.
    pub async fn statement_place(&self, member: MemberId) -> Result<StatementPlace, Refusal> {
        let began = Instant::now();
        let deadline = began + STATEMENT_WAIT.min(self.places.limits.wait);
        let taking = self.places.statements.taken(member);
        let Some(Some(place)) = before(deadline, taking).await else {
            self.refuse(Refusal::NoPlace);
            return Err(Refusal::NoPlace);
        };
        // Set once: a request asks for one place.
        let _ = self.waited.set(began.elapsed());
        Ok(place)
    }
}
