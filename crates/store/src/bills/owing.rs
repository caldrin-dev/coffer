//! What the bills that an agent's write reaches asked for before it (bill matching design §6), so
//! that [`StoreTx::commit`] can have it compared once the payments are matched: no bill may end
//! closed, or owed less, beyond what payments paid, without a member seeing it.
//!
//! Nothing is read ahead, as most writes of an agent reach no bill. Whatever changes what an item's
//! bills ask, or takes a payment off one, calls [`StoreTx::remember_bills`] before it writes: the
//! first call for an item reads it as it was. What only stops a payment from counting, as a
//! transfer does, is seen by the note of the payments that the write touched.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::BillSaid;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::plan::CalendarMonth;
use jiff::civil::Date;

use crate::changes::read_changes;
use crate::convert::{parsed, parsed_opt};
use crate::{ItemBills, StoreError, StoreTx};

/// What an agent's write reached.
#[derive(Debug, Clone, Default)]
pub struct ReachedBills {
    /// The items whose bills it may have changed, as they were before.
    pub before: Vec<ItemBills>,
    /// Those it changed nothing of, but maybe what counts of their payments: only items that an
    /// agent closed a bill of and that a member linked a payment to or answered for.
    pub others: Vec<PlannedItemId>,
    /// The payments it touched or deleted. One that counts for nothing now may have counted.
    pub payments: BTreeSet<TransactionId>,
    /// The items it touched as a whole, as a change of an account does: any of their payments may
    /// have counted before.
    pub items: BTreeSet<PlannedItemId>,
}

/// What the write of an agent reached so far.
#[derive(Debug)]
pub(crate) struct Reaching {
    actor: Actor,
    /// The household's month as the first item was read.
    month: Option<CalendarMonth>,
    /// `None` for an item that wasn't there, or that can't be read: whoever changes the plan of one
    /// or answers for its bills is refused before.
    before: BTreeMap<PlannedItemId, Option<ItemBills>>,
    items: BTreeSet<PlannedItemId>,
    payments: BTreeSet<TransactionId>,
}

impl Reaching {
    pub(crate) fn of(actor: Actor) -> Self {
        Self {
            actor,
            month: None,
            before: BTreeMap::new(),
            items: BTreeSet::new(),
            payments: BTreeSet::new(),
        }
    }

    pub(super) fn note(&mut self, item: Option<PlannedItemId>, payment: Option<TransactionId>) {
        self.items.extend(item);
        self.payments.extend(payment);
    }
}

impl StoreTx {
    /// Keeps `item` with all that is stored of its bills as it is now, if this is an agent's write
    /// and the first to reach it. Asked before anything of them is written.
    pub(crate) async fn remember_bills(&mut self, item: PlannedItemId) -> Result<(), StoreError> {
        let Some(reaching) = &self.reaching else {
            return Ok(());
        };
        if reaching.before.contains_key(&item) {
            return Ok(());
        }
        let month = match reaching.month {
            Some(month) => month,
            None => match self.day_of_bills().await? {
                Some(day) => month_of(day)?,
                None => return Ok(()),
            },
        };
        let read = match self.item_bills(item, month).await {
            Ok(bills) => Some(bills),
            Err(error) if error.is_database_fault() => return Err(error),
            Err(_) => None,
        };
        if let Some(reaching) = &mut self.reaching {
            reaching.month = Some(month);
            reaching.before.insert(item, read);
        }
        Ok(())
    }

    /// Does so for each item that `payment`, which is about to be deleted, is linked to.
    pub(crate) async fn remember_bills_paid_by(
        &mut self,
        payment: TransactionId,
    ) -> Result<(), StoreError> {
        if self.reaching.is_none() {
            return Ok(());
        }
        let rows =
            sqlx::query("SELECT DISTINCT item_id FROM bill_payments WHERE transaction_id = ?")
                .bind(payment.to_string())
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        for row in &rows {
            // An item whose id can't be read is matched with nothing.
            if let Some(item) = parsed_opt(row, "item_id").ok().flatten() {
                self.remember_bills(item).await?;
            }
        }
        if let Some(reaching) = &mut self.reaching {
            reaching.note(None, Some(payment));
        }
        Ok(())
    }

    /// The household's day now, if there is somebody to match bills.
    async fn day_of_bills(&mut self) -> Result<Option<Date>, StoreError> {
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(None);
        };
        let zone = read_changes(&mut *self.tx).await?.timezone;
        Ok(Some(matcher.day(zone.as_ref())))
    }

    /// Refuses an agent's write that leaves a bill owed for less, unseen. Asked once its payments
    /// are matched. One that reached no bill reads nothing.
    pub(crate) async fn check_what_is_owed(
        &mut self,
        reaching: Option<Reaching>,
    ) -> Result<(), StoreError> {
        let Some(reaching) = reaching else {
            return Ok(());
        };
        if reaching.before.is_empty() && reaching.items.is_empty() && reaching.payments.is_empty() {
            return Ok(());
        }
        let mut others = self.items_both_spoke_of().await?;
        others.retain(|item| !reaching.before.contains_key(item));
        let reached = ReachedBills {
            before: reaching.before.into_values().flatten().collect(),
            others,
            payments: reaching.payments,
            items: reaching.items,
        };
        if reached.before.is_empty() && reached.others.is_empty() {
            return Ok(());
        }
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(());
        };
        let Some(day) = self.day_of_bills().await? else {
            return Ok(());
        };
        let kept = matcher.keep_owed(self, &reaching.actor, day, reached);
        kept.await
    }

    /// The items of which an agent closed a bill by its word, and a member linked a payment or
    /// answered for a bill.
    async fn items_both_spoke_of(&mut self) -> Result<Vec<PlannedItemId>, StoreError> {
        let rows = sqlx::query(
            "WITH closed AS (SELECT item_id FROM bill_item_answers \
             WHERE said = 'paid_outside' AND said_by_agent NOTNULL \
             UNION SELECT item_id FROM bill_answers WHERE said <> ? AND said_by_agent NOTNULL) \
             SELECT item_id FROM closed WHERE EXISTS (SELECT 1 FROM bill_payments AS link \
             WHERE link.item_id = closed.item_id AND link.basis = 'member') \
             OR EXISTS (SELECT 1 FROM bill_answers AS answer \
             WHERE answer.item_id = closed.item_id AND answer.said_by_agent IS NULL)",
        )
        .bind(BillSaid::StillOwed.as_str())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "item_id")).collect()
    }
}

fn month_of(day: Date) -> Result<CalendarMonth, StoreError> {
    CalendarMonth::of(day).map_err(|_| StoreError::Invalid("no such month"))
}
