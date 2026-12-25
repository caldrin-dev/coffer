//! The months an item was paused through, whose bills nobody owes (bill matching design §7). A
//! bill of the month the pause began in or before, and one of the month it ended in or after, is
//! owed as if there had been none.

use std::collections::BTreeSet;

use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::CalendarMonth;
use sqlx::SqliteConnection;
use sqlx::sqlite::SqliteRow;

use super::whole::list;
use crate::changes::rows_changed;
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

/// That pauses are taken away for the time being, until [`StoreTx::put_pauses_back`].
#[must_use]
#[derive(Debug)]
pub struct WithoutPauses {
    /// What [`rows_changed`] said before.
    changed: i64,
}

impl StoreTx {
    /// Takes away the pauses of those of `items` that are paused now, as if they never had been,
    /// to see what a matching then makes of them. `None`, with nothing written, when none is.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn without_pauses(
        &mut self,
        items: &BTreeSet<PlannedItemId>,
    ) -> Result<Option<WithoutPauses>, StoreError> {
        let items = list(items);
        let is_any_paused: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM json_each(?) AS one \
             JOIN planned_items AS item ON item.id = one.value WHERE item.active = 0)",
        )
        .bind(&items)
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        if !is_any_paused {
            return Ok(None);
        }
        let changed = rows_changed(&mut self.tx).await?;
        self.savepoint("SAVEPOINT without_pauses").await?;
        for sql in [
            "DELETE FROM planned_item_pauses WHERE item_id IN (SELECT item.id \
             FROM json_each(?) AS one JOIN planned_items AS item ON item.id = one.value \
             WHERE item.active = 0)",
            "UPDATE planned_items SET active = 1 \
             WHERE active = 0 AND id IN (SELECT value FROM json_each(?))",
        ] {
            sqlx::query(sql)
                .bind(&items)
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(Some(WithoutPauses { changed }))
    }

    /// Takes back all that was written since the pauses were taken away, with that itself. None of
    /// it counts as a change of this transaction's.
    ///
    /// # Errors
    ///
    /// Backend failures. Nothing may then be committed.
    pub async fn put_pauses_back(&mut self, without: WithoutPauses) -> Result<(), StoreError> {
        self.savepoint("ROLLBACK TO without_pauses").await?;
        self.savepoint("RELEASE without_pauses").await?;
        // SQLite goes on counting the rows of what is rolled back.
        self.changed_before += rows_changed(&mut self.tx).await? - without.changed;
        Ok(())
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
    ) -> Result<Option<BillPauseRecord>, StoreError> {
        let left_open = sqlx::query(
            "UPDATE planned_item_pauses SET resumed_in = paused_in \
             WHERE item_id = ? AND resumed_in IS NULL AND paused_in <> ? RETURNING *",
        )
        .bind(item.to_string())
        .bind(month.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        begin(&mut self.tx, item, month).await?;
        let left_open = left_open.as_ref().map(from_row).transpose()?;
        Ok(left_open.map(|pause| BillPauseRecord {
            resumed_in: Some(month),
            ..pause
        }))
    }

    /// Writes that `item`, paused until now, is taken up again in `month`, and returns the pause
    /// that ends. `None` when none is written, as something that writes no pauses paused the item:
    /// since when isn't known, so no month is forgiven.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn end_bill_pause(
        &mut self,
        item: PlannedItemId,
        month: CalendarMonth,
    ) -> Result<Option<BillPauseRecord>, StoreError> {
        let row = sqlx::query(
            "UPDATE planned_item_pauses SET resumed_in = ? \
             WHERE item_id = ? AND resumed_in IS NULL RETURNING *",
        )
        .bind(month.to_string())
        .bind(item.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        row.as_ref().map(from_row).transpose()
    }
}
