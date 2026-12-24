//! The months an item was paused through, whose bills nobody owes (bill matching design §7). A
//! bill of the month the pause began in or before, and one of the month it ended in or after, is
//! owed as if there had been none.

use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::CalendarMonth;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use crate::convert::{parsed, parsed_opt};
use crate::{StoreError, StoreTx};

/// One time an item was paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillPauseRecord {
    pub item: PlannedItemId,
    /// The last month before the pause took whole ones. For an item paused since before coffer
    /// kept this, or created paused, the month before the first it could owe.
    pub paused_in: CalendarMonth,
    /// `None` while it is paused.
    pub resumed_in: Option<CalendarMonth>,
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

pub(super) fn from_row(row: &SqliteRow) -> Result<BillPauseRecord, StoreError> {
    Ok(BillPauseRecord {
        item: parsed(row, "item_id")?,
        paused_in: parsed(row, "paused_in")?,
        resumed_in: parsed_opt(row, "resumed_in")?,
    })
}

/// Writes that `item` is paused since `month`. A pause of that month that ended in it covered
/// nothing, and goes on.
pub(crate) async fn begin(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    month: CalendarMonth,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO planned_item_pauses (item_id, paused_in) VALUES (?, ?) \
         ON CONFLICT (item_id, paused_in) DO UPDATE SET resumed_in = NULL",
    )
    .bind(item.to_string())
    .bind(month.to_string())
    .execute(conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    Ok(())
}

impl StoreTx {
    /// Writes that `item`, active until now, is paused in `month`, the household's current one.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist or is paused already.
    pub async fn begin_bill_pause(
        &mut self,
        item: PlannedItemId,
        month: CalendarMonth,
    ) -> Result<(), StoreError> {
        begin(&mut self.tx, item, month).await
    }

    /// Writes that `item`, paused until now, is taken up again in `month`, and returns the pause
    /// that ends.
    ///
    /// # Errors
    ///
    /// `NotFound` if it isn't paused; backend failures.
    pub async fn end_bill_pause(
        &mut self,
        item: PlannedItemId,
        month: CalendarMonth,
    ) -> Result<BillPauseRecord, StoreError> {
        let row = sqlx::query(
            "UPDATE planned_item_pauses SET resumed_in = ? \
             WHERE item_id = ? AND resumed_in IS NULL RETURNING *",
        )
        .bind(month.to_string())
        .bind(item.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        from_row(&row)
    }
}
