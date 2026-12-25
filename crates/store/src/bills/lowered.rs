//! The bills that an agent's write left owed for less, or closed, beyond what payments paid (bill
//! matching design §6), and what [`StoreTx::commit`] needs to find them: how the bills that the write
//! reaches stood before it.
//!
//! Nothing is read ahead, as most writes of an agent reach no bill. Whatever changes what an item's
//! bills ask, or takes a payment off one, calls [`StoreTx::remember_bills`] before it writes: the
//! first call for an item reads it as it was. `tests/it/bills/lowered.rs` fails for a new writer that
//! doesn't. What only stops a payment from counting, as a transfer does, is seen by the note of the
//! payments that the write touched.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillId, BillSaid};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::CalendarMonth;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;

use super::whole::list;
use crate::changes::read_changes;
use crate::convert::{int, parsed, parsed_opt, text, time, time_opt};
use crate::{BillPaymentScope, ItemBills, PaymentRow, SaidBy, StoreError, StoreTx};

/// An item's bills at one moment, with the payments linked to them that counted then.
#[derive(Debug, Clone)]
pub struct BillsThen {
    pub bills: ItemBills,
    pub payments: Vec<PaymentRow>,
}

/// What an agent's write reached of the bills.
#[derive(Debug, Clone, Default)]
pub struct ReachedBills {
    /// The items whose bills it may have changed, as they were before.
    pub before: Vec<BillsThen>,
    /// Those it changed nothing of, but maybe which of their payments count: only items of which an
    /// agent closed bills by its word, as no other bill is closed without its payments.
    pub others: BTreeSet<PlannedItemId>,
    /// The payments it touched. One that counts for nothing now may have counted.
    pub payments: BTreeSet<TransactionId>,
    /// The items it touched as a whole, as a change of an account does: any of their payments may
    /// have counted before.
    pub items: BTreeSet<PlannedItemId>,
}

/// A bill that an agent left owed for less than it was, or closed, beyond what payments paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredBill {
    pub bill: BillId,
    /// Which bill of its month it is, 0 for the first. A change of the days takes the first to the
    /// first and so on, so this tells whether the bill has a day since, and which.
    pub place: i64,
    /// The item's name then, as the item may be gone.
    pub item_name: String,
    /// What the bill came to: what payments paid of it and what was left to pay.
    pub before: Money,
    pub after: Money,
    pub by: SaidBy,
    pub at: Timestamp,
    /// When the agent said of the whole item what let go of the bill, if this very write said it.
    pub item_said_at: Option<Timestamp>,
}

/// What the write of an agent reached so far.
#[derive(Debug)]
pub(crate) struct Reaching {
    actor: Actor,
    /// The household's month as the first item was read.
    month: Option<CalendarMonth>,
    /// `None` for an item that wasn't there, or that can't be read: whoever changes the plan of one
    /// or answers for its bills is refused before.
    before: BTreeMap<PlannedItemId, Option<BillsThen>>,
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
        let read = match self.bills_then(item, month).await {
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

    /// Does so for each item that one of `payments`, which are about to be deleted, is linked to.
    pub(crate) async fn remember_bills_paid_by(
        &mut self,
        payments: &[TransactionId],
    ) -> Result<(), StoreError> {
        if self.reaching.is_none() {
            return Ok(());
        }
        let payments: BTreeSet<TransactionId> = payments.iter().copied().collect();
        let rows = sqlx::query(
            "SELECT DISTINCT link.item_id FROM json_each(?) AS one \
             CROSS JOIN bill_payments AS link ON link.transaction_id = one.value",
        )
        .bind(list(&payments))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        for row in &rows {
            // An item whose id can't be read is matched with nothing.
            if let Some(item) = parsed_opt(row, "item_id").ok().flatten() {
                self.remember_bills(item).await?;
            }
        }
        Ok(())
    }

    /// The bills of `item` as they are now, in `month`, the household's current one.
    ///
    /// # Errors
    ///
    /// `NotFound` for an item that isn't there; backend failures, or a row that no longer parses.
    pub async fn bills_then(
        &mut self,
        item: PlannedItemId,
        month: CalendarMonth,
    ) -> Result<BillsThen, StoreError> {
        let bills = self.item_bills(item, month).await?;
        let linked = bills.records.payments.iter().map(|one| one.transaction);
        let linked: BTreeSet<TransactionId> = linked.collect();
        let linked: Vec<TransactionId> = linked.into_iter().collect();
        let payments = if linked.is_empty() {
            Vec::new()
        } else {
            let these = BillPaymentScope::These(&linked);
            self.payments_for_bills(these).await?.rows
        };
        Ok(BillsThen { bills, payments })
    }

    /// The household's day now, if there is somebody to match bills.
    async fn day_of_bills(&mut self) -> Result<Option<Date>, StoreError> {
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(None);
        };
        let zone = read_changes(&mut *self.tx).await?.timezone;
        Ok(Some(matcher.day(zone.as_ref())))
    }

    /// Has the bills written down that an agent's write left owed for less. Asked once its payments
    /// are matched. One that reached no bill reads next to nothing.
    pub(crate) async fn note_lowered_bills(&mut self) -> Result<(), StoreError> {
        // Taken, so that what is tried out later is nobody's write.
        let Some(reaching) = self.reaching.take() else {
            return Ok(());
        };
        let mut others = self.closed_by_agents_beside(&reaching).await?;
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
        let noted = matcher.note_lowered(self, &reaching.actor, day, reached);
        noted.await
    }

    /// Of the items that a touched payment is linked to, or that were touched as a whole, those of
    /// which an agent closed bills by its word.
    async fn closed_by_agents_beside(
        &mut self,
        reaching: &Reaching,
    ) -> Result<BTreeSet<PlannedItemId>, StoreError> {
        if reaching.items.is_empty() && reaching.payments.is_empty() {
            return Ok(BTreeSet::new());
        }
        let rows = sqlx::query(
            "WITH beside AS (SELECT link.item_id AS id FROM json_each(?1) AS one \
             CROSS JOIN bill_payments AS link ON link.transaction_id = one.value \
             UNION SELECT value FROM json_each(?2)) \
             SELECT id FROM beside WHERE EXISTS (SELECT 1 FROM bill_item_answers AS said \
             WHERE said.item_id = id AND said.said = 'paid_outside' AND said.said_by_agent NOTNULL) \
             OR EXISTS (SELECT 1 FROM bill_answers AS answer \
             WHERE answer.item_id = id AND answer.said <> ?3 AND answer.said_by_agent NOTNULL)",
        )
        .bind(list(&reaching.payments))
        .bind(list(&reaching.items))
        .bind(BillSaid::StillOwed.as_str())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "id")).collect()
    }

    /// Writes that an agent left a bill owed for less.
    ///
    /// # Errors
    ///
    /// Backend failures, including one that isn't by an agent and one that isn't less.
    pub async fn add_lowered_bill(&mut self, one: &LoweredBill) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bills_lowered (item_id, item_name, due_on, before_minor, \
             before_currency, after_minor, after_currency, by_member, by_agent, lowered_at, \
             item_said_at, place) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(one.bill.item.to_string())
        .bind(&one.item_name)
        .bind(one.bill.on.to_string())
        .bind(one.before.minor_units)
        .bind(one.before.currency.as_str())
        .bind(one.after.minor_units)
        .bind(one.after.currency.as_str())
        .bind(one.by.member.to_string())
        .bind(one.by.agent.map(|agent| agent.to_string()))
        .bind(one.at.as_millisecond())
        .bind(one.item_said_at.map(Timestamp::as_millisecond))
        .bind(one.place)
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Ends what is written of the bills of `item` from `from` on: a member changes at `at` what they
    /// cost or their days, so what they come to is what that member said, and no agent's doing.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn end_lowered_bills(
        &mut self,
        item: PlannedItemId,
        from: Date,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE bills_lowered SET ended_at = ? \
             WHERE item_id = ? AND due_on >= ? AND ended_at IS NULL",
        )
        .bind(at.as_millisecond())
        .bind(item.to_string())
        .bind(from.to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// The bills that agents left owed for less since `since`, the first first, but for those that
    /// [`Self::end_lowered_bills`] ended.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn lowered_bills(
        &mut self,
        since: Timestamp,
    ) -> Result<Vec<LoweredBill>, StoreError> {
        let rows = sqlx::query(
            "SELECT * FROM bills_lowered WHERE lowered_at >= ? AND ended_at IS NULL ORDER BY seq",
        )
        .bind(since.as_millisecond())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(from_row).collect()
    }
}

fn from_row(row: &SqliteRow) -> Result<LoweredBill, StoreError> {
    let money = |minor: &str, currency: &str| {
        Ok::<_, StoreError>(Money {
            minor_units: int(row, minor)?,
            currency: Currency::parse(&text(row, currency)?).map_err(StoreError::backend)?,
        })
    };
    Ok(LoweredBill {
        bill: super::bill(row)?,
        place: int(row, "place")?,
        item_name: text(row, "item_name")?,
        before: money("before_minor", "before_currency")?,
        after: money("after_minor", "after_currency")?,
        by: SaidBy {
            member: parsed(row, "by_member")?,
            agent: parsed_opt(row, "by_agent")?,
        },
        at: time(row, "lowered_at")?,
        item_said_at: time_opt(row, "item_said_at")?,
    })
}

fn month_of(day: Date) -> Result<CalendarMonth, StoreError> {
    CalendarMonth::of(day).map_err(|_| StoreError::Invalid("no such month"))
}
