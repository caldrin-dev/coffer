//! What was said of whether a bill is approximate, and which names a member took off it (bill
//! matching design §4). The names an item has are with the other records of its bills.

use std::collections::BTreeMap;

use coffer_domain::bills::BillName;
use coffer_domain::ids::{MemberId, PlannedItemId};
use coffer_domain::plan::CalendarMonth;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use super::{PROPOSED, SaidBy, read, said_by};
use crate::convert::{corrupt, int, parsed, parsed_opt, text, time};
use crate::{StoreError, StoreTx};

/// The most refused names of one item that are read at once, the latest.
pub const LATEST_REFUSED: i64 = 20;

const SAID: &str = "said";

/// How far a mark is agreed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillMarkState {
    /// An agent proposed that the bill is approximate. It does nothing.
    Proposed,
    Said {
        /// From which month's bills on it counts. `None` when it changes no bill.
        counts_from: Option<CalendarMonth>,
    },
}

/// Something proposed or said of whether a bill is approximate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillMarkRecord {
    pub item: PlannedItemId,
    pub approximate: bool,
    pub state: BillMarkState,
    /// The household's day it was said on.
    pub written_on: Date,
    pub by: SaidBy,
    pub at: Timestamp,
}

impl BillMarkRecord {
    /// From which month's bills on it counts, if it changes any.
    #[must_use]
    pub fn counts_from(&self) -> Option<CalendarMonth> {
        match self.state {
            BillMarkState::Said { counts_from } => counts_from,
            BillMarkState::Proposed => None,
        }
    }
}

/// A name that a member took off an item themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedBillName {
    pub item: PlannedItemId,
    /// As [`BillName`] writes them.
    pub words: String,
    pub by: MemberId,
    pub at: Timestamp,
}

fn mark_from_row(row: &SqliteRow) -> Result<BillMarkRecord, StoreError> {
    let state = match text(row, "state")?.as_str() {
        PROPOSED => BillMarkState::Proposed,
        SAID => BillMarkState::Said {
            counts_from: parsed_opt(row, "counts_from")?,
        },
        _ => return Err(corrupt("a bill's mark is in no known state")),
    };
    Ok(BillMarkRecord {
        item: parsed(row, "item_id")?,
        approximate: int(row, "approximate")? == 1,
        state,
        written_on: parsed(row, "written_on")?,
        by: said_by(row)?,
        at: time(row, "said_at")?,
    })
}

/// The marks of `item`, or of every one, by item, the oldest first.
pub(super) async fn marks(
    conn: &mut SqliteConnection,
    item: Option<PlannedItemId>,
) -> Result<Vec<BillMarkRecord>, StoreError> {
    read(conn, "bill_marks", item, "item_id, seq", mark_from_row).await
}

impl StoreTx {
    /// Everything proposed and said of whether the bills of `item` are approximate, the oldest
    /// first.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn bill_marks_of(
        &mut self,
        item: PlannedItemId,
    ) -> Result<Vec<BillMarkRecord>, StoreError> {
        marks(&mut self.tx, Some(item)).await
    }

    /// Adds what is said or proposed of whether a bill is approximate. What was said before stays
    /// written, and counts for the months before this one does.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist and a proposal without an agent.
    pub async fn add_bill_mark(&mut self, record: &BillMarkRecord) -> Result<(), StoreError> {
        let state = match record.state {
            BillMarkState::Proposed => PROPOSED,
            BillMarkState::Said { .. } => SAID,
        };
        sqlx::query(
            "INSERT INTO bill_marks (item_id, seq, approximate, state, counts_from, written_on, \
             said_by_member, said_by_agent, said_at) \
             SELECT ?1, coalesce(max(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 \
             FROM bill_marks WHERE item_id = ?1",
        )
        .bind(record.item.to_string())
        .bind(record.approximate)
        .bind(state)
        .bind(record.counts_from().map(|month| month.to_string()))
        .bind(record.written_on.to_string())
        .bind(record.by.member.to_string())
        .bind(record.by.agent.map(|agent| agent.to_string()))
        .bind(record.at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        if record.counts_from().is_some() {
            // It changes what closes a bill, so the matching looks at the item again. No trigger
            // notes it, as they do other writes, since a mark is written nowhere but here.
            sqlx::query(
                "INSERT INTO bills_to_match (item_id) VALUES (?) \
                 ON CONFLICT (item_id) DO UPDATE SET waits = 0",
            )
            .bind(record.item.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// The names a member took off `item`, or off each item, the latest first and at most
    /// [`LATEST_REFUSED`] of each.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn latest_refused_bill_names(
        &mut self,
        item: Option<PlannedItemId>,
    ) -> Result<Vec<RefusedBillName>, StoreError> {
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT refused.* FROM planned_items AS item \
             JOIN bill_names_refused AS refused ON refused.item_id = item.id \
             WHERE refused.words IN (SELECT words FROM bill_names_refused \
             WHERE item_id = item.id ORDER BY seq DESC LIMIT ",
        );
        query.push_bind(LATEST_REFUSED).push(")");
        if let Some(item) = item {
            query.push(" AND item.id = ").push_bind(item.to_string());
        }
        query.push(" ORDER BY refused.item_id, refused.seq DESC");
        let rows = query.build().fetch_all(&mut *self.tx).await;
        let rows = rows.map_err(StoreError::from_sqlx)?;
        let rows = rows.iter().map(|row| {
            Ok(RefusedBillName {
                item: parsed(row, "item_id")?,
                words: text(row, "words")?,
                by: parsed(row, "said_by_member")?,
                at: time(row, "said_at")?,
            })
        });
        rows.collect()
    }

    /// Whether a member took `name` off `item`, however long ago.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn is_bill_name_refused(
        &mut self,
        item: PlannedItemId,
        name: &BillName,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM bill_names_refused WHERE item_id = ? AND words = ?)",
        )
        .bind(item.to_string())
        .bind(name.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)
    }

    /// Writes that a member took `name` off `item`.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn refuse_bill_name(
        &mut self,
        item: PlannedItemId,
        name: &BillName,
        by: MemberId,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bill_names_refused (item_id, words, seq, said_by_member, said_at) \
             SELECT ?1, ?2, coalesce(max(seq), 0) + 1, ?3, ?4 \
             FROM bill_names_refused WHERE item_id = ?1 \
             ON CONFLICT (item_id, words) DO UPDATE SET seq = excluded.seq, \
             said_by_member = excluded.said_by_member, said_at = excluded.said_at",
        )
        .bind(item.to_string())
        .bind(name.to_string())
        .bind(by.to_string())
        .bind(at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// The closings of `item`, or of every one, as [`ItemBills::closings`](crate::ItemBills) holds
    /// them.
    pub(super) async fn bill_closings(
        &mut self,
        item: Option<PlannedItemId>,
    ) -> Result<Vec<(PlannedItemId, Date, bool)>, StoreError> {
        read(
            &mut self.tx,
            "bill_closings",
            item,
            "item_id, due_on",
            |row| {
                let opened = int(row, "opened")? == 1;
                Ok((parsed(row, "item_id")?, parsed(row, "due_on")?, opened))
            },
        )
        .await
    }

    /// Replaces the closings of `item` with `closings`.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn set_bill_closings(
        &mut self,
        item: PlannedItemId,
        closings: &BTreeMap<Date, bool>,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM bill_closings WHERE item_id = ?")
            .bind(item.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        for (on, opened) in closings {
            sqlx::query("INSERT INTO bill_closings (item_id, due_on, opened) VALUES (?, ?, ?)")
                .bind(item.to_string())
                .bind(on.to_string())
                .bind(opened)
                .execute(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        }
        Ok(())
    }

    /// Ends the closings of bills that no payment is left of. The matching asks it before it links
    /// another payment to one, so that this one finds the bill as it was said to be last.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn end_unpaid_bill_closings(&mut self) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE bill_closings SET opened = 1 WHERE opened = 0 AND NOT EXISTS \
             (SELECT 1 FROM bill_payments AS paid WHERE paid.item_id = bill_closings.item_id \
             AND paid.due_on = bill_closings.due_on)",
        )
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Forgets that a member took `name` off `item`, if one did.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn allow_bill_name(
        &mut self,
        item: PlannedItemId,
        name: &BillName,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM bill_names_refused WHERE item_id = ? AND words = ?")
            .bind(item.to_string())
            .bind(name.to_string())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
