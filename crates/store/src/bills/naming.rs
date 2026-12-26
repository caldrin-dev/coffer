//! What was said of whether a bill is approximate, and which names a member took off it (bill
//! matching design §4). The names an item has are with the other records of its bills.

use std::collections::BTreeSet;

use coffer_domain::bills::BillName;
use coffer_domain::ids::{MemberId, PlannedItemId};
use jiff::Timestamp;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use super::{PROPOSED, SaidBy, read, said_by};
use crate::convert::{corrupt, int, parsed, text, time};
use crate::{StoreError, StoreTx};

/// The most refused names of one item that are read at once, the latest.
pub const LATEST_REFUSED: i64 = 20;

const SAID: &str = "said";

/// How far a mark is agreed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillMarkState {
    /// An agent proposed that the bill is approximate. It does nothing.
    Proposed,
    Said,
}

/// Something proposed or said of whether a bill is approximate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillMarkRecord {
    pub item: PlannedItemId,
    pub approximate: bool,
    pub state: BillMarkState,
    pub by: SaidBy,
    pub at: Timestamp,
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
        SAID => BillMarkState::Said,
        _ => return Err(corrupt("a bill's mark is in no known state")),
    };
    Ok(BillMarkRecord {
        item: parsed(row, "item_id")?,
        approximate: int(row, "approximate")? == 1,
        state,
        by: said_by(row)?,
        at: time(row, "said_at")?,
    })
}

/// The marks of `item`, or of every one, by item: at most one that is said and one that is proposed
/// of each.
pub(super) async fn marks(
    conn: &mut SqliteConnection,
    item: Option<PlannedItemId>,
) -> Result<Vec<BillMarkRecord>, StoreError> {
    read(conn, "bill_marks", item, "item_id, state", mark_from_row).await
}

/// How many times the names or the mark of `item`, or of every one, were changed. One that never
/// was isn't there.
pub(super) async fn names_changed(
    conn: &mut SqliteConnection,
    item: Option<PlannedItemId>,
) -> Result<Vec<(PlannedItemId, i64)>, StoreError> {
    read(conn, "bill_names_changed", item, "item_id", |row| {
        Ok((parsed(row, "item_id")?, int(row, "times")?))
    })
    .await
}

impl StoreTx {
    /// The items said to be approximate, whatever else the plan made of them since.
    ///
    /// # Errors
    ///
    /// Backend failures, or an id that no longer parses.
    pub async fn items_marked_approximate(
        &mut self,
    ) -> Result<BTreeSet<PlannedItemId>, StoreError> {
        let rows =
            sqlx::query("SELECT item_id FROM bill_marks WHERE state = ? AND approximate = 1")
                .bind(SAID)
                .fetch_all(&mut *self.tx)
                .await
                .map_err(StoreError::from_sqlx)?;
        rows.iter().map(|row| parsed(row, "item_id")).collect()
    }

    /// What is said and what is proposed of whether the bills of `item` are approximate.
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

    /// Writes what is said or proposed of whether a bill is approximate, in place of what was. What
    /// is said answers a proposal, which goes. Saying that it is has every link of the item close
    /// its bill, and no later word takes that back. The link of a payment that isn't posted, or
    /// that its bank took back, does so once the payment is there, if the mark still stands.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist and a proposal without an agent.
    pub async fn set_bill_mark(&mut self, record: &BillMarkRecord) -> Result<(), StoreError> {
        let state = match record.state {
            BillMarkState::Proposed => PROPOSED,
            BillMarkState::Said => SAID,
        };
        sqlx::query(
            "INSERT INTO bill_marks (item_id, state, approximate, said_by_member, said_by_agent, \
             said_at) VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT (item_id, state) DO UPDATE SET approximate = excluded.approximate, \
             said_by_member = excluded.said_by_member, said_by_agent = excluded.said_by_agent, \
             said_at = excluded.said_at",
        )
        .bind(record.item.to_string())
        .bind(state)
        .bind(record.approximate)
        .bind(record.by.member.to_string())
        .bind(record.by.agent.map(|agent| agent.to_string()))
        .bind(record.at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        if record.state == BillMarkState::Proposed {
            return Ok(());
        }
        self.write_of_item(
            "DELETE FROM bill_marks WHERE item_id = ? AND state = 'proposed'",
            record.item,
        )
        .await?;
        if record.approximate {
            self.write_of_item(
                "UPDATE bill_payments SET closes = 1 WHERE item_id = ? AND closes = 0 \
                 AND EXISTS (SELECT 1 FROM transactions AS t WHERE t.id = transaction_id \
                 AND t.pending = 0 AND t.flag_source_removed = 0)",
                record.item,
            )
            .await?;
        }
        // It changes which payments pay a bill, so the matching looks at the item again. No trigger
        // notes it, as they do other writes, since a mark is written nowhere but here.
        self.write_of_item(
            "INSERT INTO bills_to_match (item_id) VALUES (?) \
             ON CONFLICT (item_id) DO UPDATE SET waits = 0",
            record.item,
        )
        .await
    }

    /// Counts one more change of the names or the mark of `item`, which
    /// [`ItemBills::names_changed`](crate::ItemBills) holds.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn count_bill_names_change(&mut self, item: PlannedItemId) -> Result<(), StoreError> {
        self.write_of_item(
            "INSERT INTO bill_names_changed (item_id, times) VALUES (?, 1) \
             ON CONFLICT (item_id) DO UPDATE SET times = times + 1",
            item,
        )
        .await
    }

    /// Runs `sql`, whose one parameter is `item`.
    async fn write_of_item(
        &mut self,
        sql: &'static str,
        item: PlannedItemId,
    ) -> Result<(), StoreError> {
        let written = sqlx::query(sql).bind(item.to_string());
        let written = written.execute(&mut *self.tx).await;
        written.map(|_| ()).map_err(StoreError::from_sqlx)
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
