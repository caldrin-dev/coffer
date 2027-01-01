//! Cancelling a change that waits of how an item's bills are paid (autopay design §7.5), for the
//! button on a bill's page: from its day what held just before goes on. A change may be stored as
//! several words, when later ones say the same again, and all of them go at once, so that it never
//! comes back from a later day. What agents said after it goes by the rule for any word of a
//! member's (`how_paid.rs`).

use std::collections::BTreeSet;

use coffer_domain::bills::{BillFact, BillWay};
use coffer_domain::identity::Actor;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::policy::{Action, authorize};
use coffer_store::BillWayRecord;
use jiff::civil::Date;

use super::written::Written;
use super::{UNREADABLE, conflict, how_paid, read};
use crate::bills::whose::Speaker;
use crate::ledger::bill_names::month_of;
use crate::ledger::bills::item_as_shown;
use crate::ledger::bills::ways::Ways;
use crate::ledger::{Ledger, LedgerError, Stale, audit};

// The page knows it by name.
pub(crate) const NO_CHANGE_WAITS: &str = "no change of that waits for that day";

/// Which change to cancel.
#[derive(Debug, Clone)]
pub struct CancelChange {
    pub fact: BillFact,
    /// The day it waits for.
    pub on: Date,
    /// The item's `revision` that the person decided on.
    pub revision: String,
}

/// What held just before the change of `on`, and the days from which to say it: `on` itself and
/// that of each word after it that says the same as the change. `words` are those of one fact, by
/// day; `None` when none of them starts on that day.
fn undone(words: &[&BillWayRecord], (fact, on): (BillFact, Date)) -> Option<(BillWay, Vec<Date>)> {
    let at = words.iter().position(|one| one.from == Some(on))?;
    let (before, later) = words.split_at(at);
    let change = later.first()?;
    let not_known = match fact {
        BillFact::Autopay => BillWay::Autopay(None),
        BillFact::PaidFrom => BillWay::PaidFrom(None),
    };
    let held = before.last().map_or(not_known, |one| one.way.clone());
    let same = later.iter().take_while(|one| one.way == change.way);
    Some((held, same.filter_map(|one| one.from).collect()))
}

impl Ledger {
    /// Cancels a change that waits of how `item`'s bills are paid: what held just before it goes on
    /// from its day, and isn't known from then if nobody had spoken.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] for an agent, whatever its token holds, and unless
    /// [`Self::authorize_plan_write`] allows it; [`LedgerError::NotFound`] for an unknown item or a
    /// goal; [`LedgerError::ChangedSince`] when the item isn't as the revision says any more;
    /// [`LedgerError::Invalid`] when no change waits for that day, the item is no bill then, or what
    /// held before can't be said any more, such as a closed account; [`LedgerError::Conflict`] when
    /// something stored of the item can't be read; storage failures.
    pub async fn cancel_bill_change(
        &self,
        actor: &Actor,
        item: PlannedItemId,
        asked: &CancelChange,
    ) -> Result<(), LedgerError> {
        authorize(actor, Action::CancelBillChange)?;
        self.authorize_plan_write(actor).await?;
        let now = self.clock.now();
        let mut tx = self.store.begin_for(actor, now).await?;
        let today = self.time.today_seen_by(&mut tx).await?;
        let month = month_of(today)?;
        let (stored, _) = read(&mut tx, item, today, month).await?;
        let mut ways = Ways::read(&mut tx).await?;
        let shown = item_as_shown((&stored, &ways), item, &BTreeSet::new(), None)?;
        if shown.plan_item.revision != asked.revision {
            return Err(LedgerError::ChangedSince(Stale::Bills(item)));
        }
        let of = stored.items().find(|bills| bills.item.id == item);
        let of = &of.ok_or(conflict(UNREADABLE))?.item;
        let words = ways.of(item).iter();
        let words: Vec<_> = words.filter(|one| one.way.fact() == asked.fact).collect();
        let change = undone(&words, (asked.fact, asked.on)).filter(|_| asked.on > today);
        let (held, days) = change.ok_or(LedgerError::Invalid(NO_CHANGE_WAITS))?;
        let held = vec![held];
        // The later days say nothing new, so whether the item is a bill then decides nothing.
        how_paid::day_to_say(&held, Some(asked.on), (of, &ways), month)?;
        let speaker = Speaker::of(actor);
        let mut written = Written::default();
        for day in days {
            let said = (held.clone(), Some(day));
            let new = how_paid::say(&mut tx, said.0, said.1, (item, &ways), speaker, now).await?;
            written.ways.extend(new);
            ways.read_again(&mut tx, item).await?;
        }
        if written.is_empty() {
            return Ok(());
        }
        let (action, changes) = ("bills.answer", written.changes());
        audit(&mut tx, now, actor, action, "planned_item", item, changes).await?;
        tx.commit().await?;
        Ok(())
    }
}
