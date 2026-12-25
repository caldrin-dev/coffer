//! Running a rule and taking back its work commit a batch at a time, so once begun they go on in
//! a task of their own ([`crate::tasks::Outliving`]): a client that leaves doesn't stop them
//! halfway (limits spec §5). The server lets the batch under way end before it stops, and starts
//! no other.

use std::time::Duration;

use coffer_domain::identity::Actor;
use coffer_domain::ids::RuleId;

use crate::ledger::{Ledger, LedgerError};
use crate::tasks::{Outliving, Place};

/// How long a run waits for one of the places: as long as a request may wait in all (limits
/// spec §3.2). An agent that sends six side by side has two that wait, and both get their turn.
const RUN_WAIT: Duration = Duration::from_secs(25);

/// The places rules run and are taken back in.
pub(in crate::ledger) fn places() -> Outliving {
    Outliving::waiting(RUN_WAIT)
}

/// Every place to run a rule in, taken by a test: free again when dropped, or one at a time.
#[cfg(feature = "testkit")]
#[derive(Debug)]
pub struct TakenRulePlaces(Vec<Place>);

#[cfg(feature = "testkit")]
impl TakenRulePlaces {
    /// Frees one of them.
    pub fn free_one(&mut self) {
        self.0.pop();
    }
}

impl Ledger {
    /// Takes every place to run a rule in, so the next run waits.
    #[cfg(feature = "testkit")]
    pub async fn take_rule_places(&self) -> TakenRulePlaces {
        let mut taken = Vec::new();
        while self.rule_work.has_room() {
            taken.extend(self.rule_work.place().await);
        }
        TakenRulePlaces(taken)
    }

    /// A place to run rule `id` or take back its work in, and `actor` as it stands once it came
    /// free, since that may take seconds. Nothing is changed before it is given, and whoever
    /// waits holds neither a connection nor a turn to write.
    pub(super) async fn rule_place(
        &self,
        actor: &Actor,
        id: RuleId,
    ) -> Result<(Place, Actor), LedgerError> {
        tracing::debug!(rule = %id, "a rule asks for a place to work in");
        let place = self.rule_work.place().await;
        let place = place.ok_or(LedgerError::RulesBusy)?;
        let actor = self.access.current(actor, self.clock.now()).await?;
        Ok((place, actor))
    }

    /// Asked before each batch, whatever was done before.
    pub(super) fn unless_stopping(&self) -> Result<(), LedgerError> {
        if self.rule_work.is_closed() {
            return Err(LedgerError::RuleCutShort);
        }
        Ok(())
    }

    /// Lets no rule start to run or be taken back any more, those that wait for a place
    /// included, and ends those that go on at their next batch. The server calls it as soon as
    /// it is told to stop. Nor does any count of words begin then.
    pub(crate) fn close_rule_work(&self) {
        self.rule_work.close();
        self.word_counts.close();
    }

    /// Waits until no rule runs or is taken back. The server calls it once it answers no more
    /// requests, before it stops.
    pub(crate) async fn rule_work_settled(&self) {
        self.rule_work.finished().await;
    }
}

/// Performs `work`, called `task` in the log, to its end in `place`, and answers what it
/// answers. Why it failed is logged when nobody waits for the answer any more.
pub(super) async fn to_the_end<T: Send + 'static>(
    place: Place,
    task: &'static str,
    work: impl Future<Output = Result<T, LedgerError>> + Send + 'static,
) -> Result<T, LedgerError> {
    let unheard = async move |result| {
        if let Ok(Err(error)) = result {
            tracing::warn!(task, ?error, "ended early after its request went away");
        }
    };
    let ended = place.run(task, work, unheard).await;
    ended.unwrap_or(Err(LedgerError::Internal("a rule's work panicked")))
}
