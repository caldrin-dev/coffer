//! The bills that an agent's write left owed for less, or closed, beyond what payments paid (bill
//! matching design §6): what is written of them, and what [`StoreTx::commit`] hands to whoever knows
//! what a bill comes to. That compares two real states: the one the write leaves, and the one that
//! stood before it ([`StoreTx::before`]).

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use coffer_domain::bills::BillId;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::money::{Currency, Money};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;

use super::whole::list;
use crate::convert::{int, parsed, parsed_opt, text, time};
use crate::{SaidBy, StoreError, StoreTx};

/// A bill that an agent left owed for less than it was, or closed, beyond what payments paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredBill {
    /// On the day it had before.
    pub bill: BillId,
    /// Which bill of its month it was, 0 for the first: the same one is there whatever day the plan
    /// gives it since.
    pub place: i64,
    /// The item's name then, as the item may be gone.
    pub item_name: String,
    /// What the bill came to: what payments paid of it and what was left to pay.
    pub before: Money,
    pub after: Money,
    pub by: SaidBy,
    /// When the agent asked for the write, as whatever else it wrote says.
    pub at: Timestamp,
}

/// What a write reached so far.
#[derive(Debug, Default)]
pub(crate) struct Reaching {
    /// Who asked for it and when, unless it is the server's own.
    asked: Option<(SaidBy, Timestamp)>,
    items: BTreeSet<PlannedItemId>,
    payments: BTreeSet<TransactionId>,
}

impl Reaching {
    pub(super) fn note(&mut self, item: Option<PlannedItemId>, payment: Option<TransactionId>) {
        self.items.extend(item);
        self.payments.extend(payment);
    }
}

impl StoreTx {
    /// `item` is deleted, and the triggers' note of it with it.
    pub(crate) fn note_deleted(&mut self, item: PlannedItemId) {
        if let Some(reaching) = &mut self.reaching {
            reaching.note(Some(item), None);
        }
    }

    /// This is a write that `actor` asked for at `now`. What was matched so far is none of it.
    pub(crate) fn asked_by(&mut self, actor: &Actor, now: Timestamp) {
        let by = SaidBy {
            member: actor.member,
            agent: actor.agent(),
        };
        self.reaching = Some(Reaching {
            asked: Some((by, now)),
            ..Reaching::default()
        });
    }

    /// Has the bills that this write reached held against what stood before it, once its payments
    /// are matched. Whoever wrote may end what is written of a bill; only an agent's write adds any.
    pub(crate) async fn note_lowered_bills(&mut self) -> Result<(), StoreError> {
        // Taken, so that what is tried out later is nobody's write.
        let Some(reaching) = self.reaching.take() else {
            return Ok(());
        };
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(());
        };
        if reaching.items.is_empty() && reaching.payments.is_empty() {
            return Ok(());
        }
        // A link that went noted its item, so a payment that is linked to nothing now, beside no item
        // noted, was linked to nothing before.
        let mut items = self
            .items_beside(&reaching.items, &reaching.payments)
            .await?;
        if items.is_empty() {
            return Ok(());
        }
        let is_agents = reaching.asked.is_some_and(|(by, _)| by.agent.is_some());
        if !is_agents && !self.has_lowered_bills().await? {
            return Ok(());
        }
        let mut before = self.before().await?;
        // What a payment pays of one bill rests on what else it is linked to, now or before.
        loop {
            let mut beside = before.items_beside(&items, &reaching.payments).await?;
            beside.extend(self.items_beside(&items, &reaching.payments).await?);
            if beside == items {
                break;
            }
            items = beside;
        }
        let noted = matcher.note_lowered(self, &mut before, &items, reaching.asked);
        noted.await?;
        before.commit().await
    }

    async fn has_lowered_bills(&mut self) -> Result<bool, StoreError> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bills_lowered WHERE ended_at IS NULL)")
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)
    }

    /// Writes that an agent left a bill owed for less.
    ///
    /// # Errors
    ///
    /// Backend failures, including one that isn't by an agent and one that isn't less.
    pub async fn add_lowered_bill(&mut self, one: &LoweredBill) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bills_lowered (item_id, item_name, due_on, place, before_minor, \
             before_currency, after_minor, after_currency, by_member, by_agent, lowered_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(one.bill.item.to_string())
        .bind(&one.item_name)
        .bind(one.bill.on.to_string())
        .bind(one.place)
        .bind(one.before.minor_units)
        .bind(one.before.currency.as_str())
        .bind(one.after.minor_units)
        .bind(one.after.currency.as_str())
        .bind(one.by.member.to_string())
        .bind(one.by.agent.map(|agent| agent.to_string()))
        .bind(one.at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Ends at `at`, for good, the entry that [`Self::lowered_bills`] gave with `seq`.
    ///
    /// # Errors
    ///
    /// Backend failures, including one that is ended already.
    pub async fn end_lowered_bill(&mut self, seq: i64, at: Timestamp) -> Result<(), StoreError> {
        sqlx::query("UPDATE bills_lowered SET ended_at = ? WHERE seq = ?")
            .bind(at.as_millisecond())
            .bind(seq)
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Ends what is written of the bills that `item` had on `days`, and says whether there was any: a
    /// member changes at `at` what they cost or their days, or settles their month, so what they come
    /// to is what that member said, and no agent's doing.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn end_lowered_bills(
        &mut self,
        item: PlannedItemId,
        days: RangeInclusive<Date>,
        at: Timestamp,
    ) -> Result<bool, StoreError> {
        let ended = sqlx::query(
            "UPDATE bills_lowered SET ended_at = ? \
             WHERE item_id = ? AND due_on BETWEEN ? AND ? AND ended_at IS NULL",
        )
        .bind(at.as_millisecond())
        .bind(item.to_string())
        .bind(days.start().to_string())
        .bind(days.end().to_string())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(ended.rows_affected() > 0)
    }

    /// The entries written since `since` that nothing ended, the first first, each with its number.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn lowered_bills(
        &mut self,
        since: Timestamp,
    ) -> Result<Vec<(i64, LoweredBill)>, StoreError> {
        let rows = sqlx::query(
            "SELECT * FROM bills_lowered WHERE lowered_at >= ? AND ended_at IS NULL ORDER BY seq",
        )
        .bind(since.as_millisecond())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        numbered(&rows)
    }

    /// Those of [`Self::lowered_bills`] that are of `items`.
    ///
    /// # Errors
    ///
    /// As [`Self::lowered_bills`].
    pub async fn lowered_bills_of(
        &mut self,
        items: &BTreeSet<PlannedItemId>,
        since: Timestamp,
    ) -> Result<Vec<(i64, LoweredBill)>, StoreError> {
        let rows = sqlx::query(
            "SELECT * FROM bills_lowered WHERE item_id IN (SELECT value FROM json_each(?)) \
             AND lowered_at >= ? AND ended_at IS NULL ORDER BY seq",
        )
        .bind(list(items))
        .bind(since.as_millisecond())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        numbered(&rows)
    }
}

/// Each entry with its number.
fn numbered(rows: &[SqliteRow]) -> Result<Vec<(i64, LoweredBill)>, StoreError> {
    let entries = rows.iter();
    let entries = entries.map(|row| Ok((int(row, "seq")?, from_row(row)?)));
    entries.collect()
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
    })
}
