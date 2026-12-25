//! The months an item was paused through, whose bills nobody owes (bill matching design §7). A
//! bill of the month the pause began in or before, and one of the month it ended in or after, is
//! owed as if there had been none.

use std::collections::BTreeSet;

use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::CalendarMonth;
use jiff::Timestamp;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use super::SaidBy;
use super::whole::list;
use crate::changes::rows_changed;
use crate::convert::{parsed, parsed_opt, time_opt};
use crate::{PlannedItemChanges, StoreError, StoreTx};

/// Who paused an item or took it up again, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillPauseAct {
    pub by: SaidBy,
    pub at: Timestamp,
}

/// One time an item was paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillPauseRecord {
    pub item: PlannedItemId,
    /// The last month before the pause took whole ones. For an item paused since before coffer
    /// kept this, or created paused, the month before the first it could owe.
    pub paused_in: CalendarMonth,
    /// `None` while it is paused.
    pub resumed_in: Option<CalendarMonth>,
    /// `None` when nobody is known to have paused it: it was created paused, or this is of before
    /// coffer kept who.
    pub paused: Option<BillPauseAct>,
    /// `None` while it is paused, and when who took it up isn't known.
    pub resumed: Option<BillPauseAct>,
}

impl BillPauseRecord {
    /// The first and last month it was paused through, once it is over; `None` when it covered
    /// no whole month.
    #[must_use]
    pub fn months(&self) -> Option<(CalendarMonth, CalendarMonth)> {
        let resumed_in = self.resumed_in?;
        let first = self.paused_in.next();
        let mut last = first;
        while last.next() < resumed_in {
            last = last.next();
        }
        (first < resumed_in).then_some((first, last))
    }
}

/// That paused items are taken up again for the time being, until [`StoreTx::put_pauses_back`].
#[must_use]
#[derive(Debug)]
pub struct TakenUpToTry {
    /// What [`rows_changed`] said before.
    changed: i64,
}

impl StoreTx {
    /// Takes those of `items` that are paused now up again in `month`, the household's current one,
    /// by the same writes as whoever does it for good, to see what a matching then makes of them:
    /// the months of this pause and of those before aren't owed. `None`, with nothing written, when
    /// none is paused.
    ///
    /// One whose pause can't be read stays paused, as nobody could take it up.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn take_up_to_try(
        &mut self,
        items: &BTreeSet<PlannedItemId>,
        month: CalendarMonth,
        now: Timestamp,
    ) -> Result<Option<TakenUpToTry>, StoreError> {
        let rows = sqlx::query(
            "SELECT item.id FROM json_each(?) AS one \
             JOIN planned_items AS item ON item.id = one.value WHERE item.active = 0",
        )
        .bind(list(items))
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        if rows.is_empty() {
            return Ok(None);
        }
        let changed = rows_changed(&mut self.tx).await?;
        self.savepoint("SAVEPOINT taken_up").await?;
        for row in &rows {
            let item: PlannedItemId = parsed(row, "id")?;
            match self.end_bill_pause(item, month, None).await {
                Ok(_) => {}
                Err(error) if error.is_database_fault() => return Err(error),
                Err(_) => continue,
            }
            let active = PlannedItemChanges {
                active: Some(true),
                ..PlannedItemChanges::default()
            };
            self.update_planned_item(item, active, now).await?;
        }
        Ok(Some(TakenUpToTry { changed }))
    }

    /// Pauses them again as they were, and takes back all that was written since. None of it counts
    /// as a change of this transaction's.
    ///
    /// # Errors
    ///
    /// Backend failures. Nothing may then be committed.
    pub async fn put_pauses_back(&mut self, taken_up: TakenUpToTry) -> Result<(), StoreError> {
        self.savepoint("ROLLBACK TO taken_up").await?;
        self.savepoint("RELEASE taken_up").await?;
        // SQLite goes on counting the rows of what is rolled back.
        self.changed_before += rows_changed(&mut self.tx).await? - taken_up.changed;
        Ok(())
    }
}

pub(super) fn from_row(row: &SqliteRow) -> Result<BillPauseRecord, StoreError> {
    let act = |member: &str, agent: &str, at: &str| {
        let (member, at) = (parsed_opt(row, member)?, time_opt(row, at)?);
        let agent = parsed_opt(row, agent)?;
        let act = member.zip(at).map(|(member, at)| BillPauseAct {
            by: SaidBy { member, agent },
            at,
        });
        Ok::<_, StoreError>(act)
    };
    Ok(BillPauseRecord {
        item: parsed(row, "item_id")?,
        paused_in: parsed(row, "paused_in")?,
        resumed_in: parsed_opt(row, "resumed_in")?,
        paused: act("paused_by_member", "paused_by_agent", "paused_at")?,
        resumed: act("resumed_by_member", "resumed_by_agent", "resumed_at")?,
    })
}

/// Writes that `item` is paused since `month`, by `act` if somebody did. A pause of that month that
/// ended in it covered nothing, and goes on as the one of whoever paused it last.
pub(crate) async fn begin(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    month: CalendarMonth,
    act: Option<BillPauseAct>,
) -> Result<(), StoreError> {
    let agent = act.and_then(|act| act.by.agent);
    sqlx::query(
        "INSERT INTO planned_item_pauses \
         (item_id, paused_in, paused_by_member, paused_by_agent, paused_at) \
         VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (item_id, paused_in) DO UPDATE SET resumed_in = NULL, \
         paused_by_member = excluded.paused_by_member, \
         paused_by_agent = excluded.paused_by_agent, paused_at = excluded.paused_at, \
         resumed_by_member = NULL, resumed_by_agent = NULL, resumed_at = NULL",
    )
    .bind(item.to_string())
    .bind(month.to_string())
    .bind(act.map(|act| act.by.member.to_string()))
    .bind(agent.map(|agent| agent.to_string()))
    .bind(act.map(|act| act.at.as_millisecond()))
    .execute(conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    Ok(())
}

impl StoreTx {
    /// Writes that `item`, active until now, is paused in `month`, the household's current one, by
    /// `act`.
    ///
    /// Returns the pause of an earlier month that was still open, as if it had ended in `month`.
    /// Something that writes no pauses took the item up again, and since when it was active isn't
    /// known: that pause is kept but covers no month, so those it returns are owed.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn begin_bill_pause(
        &mut self,
        item: PlannedItemId,
        month: CalendarMonth,
        act: BillPauseAct,
    ) -> Result<Option<BillPauseRecord>, StoreError> {
        self.remember_bills(item).await?;
        let left_open = sqlx::query(
            "UPDATE planned_item_pauses SET resumed_in = paused_in \
             WHERE item_id = ? AND resumed_in IS NULL AND paused_in <> ? RETURNING *",
        )
        .bind(item.to_string())
        .bind(month.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        begin(&mut self.tx, item, month, Some(act)).await?;
        let left_open = left_open.as_ref().map(from_row).transpose()?;
        Ok(left_open.map(|pause| BillPauseRecord {
            resumed_in: Some(month),
            ..pause
        }))
    }

    /// Writes that `item`, paused until now, is taken up again in `month`, by `act` unless it is
    /// only tried, and returns the pause that ends. `None` when none is written, as something that
    /// writes no pauses paused the item: since when isn't known, so no month is forgiven.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn end_bill_pause(
        &mut self,
        item: PlannedItemId,
        month: CalendarMonth,
        act: Option<BillPauseAct>,
    ) -> Result<Option<BillPauseRecord>, StoreError> {
        self.remember_bills(item).await?;
        let agent = act.and_then(|act| act.by.agent);
        let row = sqlx::query(
            "UPDATE planned_item_pauses SET resumed_in = ?, resumed_by_member = ?, \
             resumed_by_agent = ?, resumed_at = ? \
             WHERE item_id = ? AND resumed_in IS NULL RETURNING *",
        )
        .bind(month.to_string())
        .bind(act.map(|act| act.by.member.to_string()))
        .bind(agent.map(|agent| agent.to_string()))
        .bind(act.map(|act| act.at.as_millisecond()))
        .bind(item.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        row.as_ref().map(from_row).transpose()
    }
}
