//! What somebody said once of an item and counts for all of its bills from a day on: it ended, or it
//! is paid where coffer can't see (bill matching design §6). That it ended is in its schedule too,
//! which is what every reader goes by. Here are who said it, when, and what taking it back needs.

use coffer_domain::ids::PlannedItemId;
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::convert::{corrupt, int, parsed, parsed_opt, text, time};
use crate::members::expect_one;
use crate::{SaidBy, StoreError, StoreTx};

/// What was said of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillItemSaid {
    /// It has no bill from that day on.
    Ended {
        /// The end its schedule had before.
        had_end_on: Option<Date>,
        /// Whether somebody changed its schedule since. It is read, and never written.
        schedule_changed: bool,
    },
    /// Nobody can see its payments here from that day on.
    PaidOutside,
}

impl BillItemSaid {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ended { .. } => "ended",
            Self::PaidOutside => "paid_outside",
        }
    }
}

/// What somebody said of an item. It has at most one of each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillItemAnswer {
    pub item: PlannedItemId,
    pub said: BillItemSaid,
    /// The day it counts from.
    pub from: Date,
    pub by: SaidBy,
    pub at: Timestamp,
}

fn from_row(row: &SqliteRow) -> Result<BillItemAnswer, StoreError> {
    let said = match text(row, "said")?.as_str() {
        "ended" => BillItemSaid::Ended {
            had_end_on: parsed_opt(row, "had_end_on")?,
            schedule_changed: int(row, "schedule_changed")? == 1,
        },
        "paid_outside" => BillItemSaid::PaidOutside,
        _ => return Err(corrupt("an item's answer is of no known kind")),
    };
    Ok(BillItemAnswer {
        item: parsed(row, "item_id")?,
        said,
        from: parsed(row, "from_on")?,
        by: SaidBy {
            member: parsed(row, "said_by_member")?,
            agent: parsed_opt(row, "said_by_agent")?,
        },
        at: time(row, "said_at")?,
    })
}

/// What was said of `item`, or of every one, by item.
pub(crate) async fn read(
    conn: &mut SqliteConnection,
    item: Option<PlannedItemId>,
) -> Result<Vec<BillItemAnswer>, StoreError> {
    let rows = rows(conn, item).await?;
    rows.iter().map(from_row).collect()
}

/// What was said of `item`, but for what no longer parses.
pub(crate) async fn read_readable(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
) -> Result<Vec<BillItemAnswer>, StoreError> {
    let rows = rows(conn, Some(item)).await?;
    Ok(rows.iter().map(from_row).filter_map(Result::ok).collect())
}

async fn rows(
    conn: &mut SqliteConnection,
    item: Option<PlannedItemId>,
) -> Result<Vec<SqliteRow>, StoreError> {
    let mut query = QueryBuilder::<Sqlite>::new(
        "SELECT said.*, said.schedules IS NOT (SELECT COALESCE(MAX(seq), 0) \
         FROM planned_item_schedules AS one WHERE one.item_id = said.item_id) AS schedule_changed \
         FROM bill_item_answers AS said",
    );
    if let Some(item) = item {
        query
            .push(" WHERE said.item_id = ")
            .push_bind(item.to_string());
    }
    query.push(" ORDER BY said.item_id, said.said");
    let rows = query.build().fetch_all(conn).await;
    rows.map_err(StoreError::from_sqlx)
}

impl StoreTx {
    /// What was said of `item` as a whole.
    ///
    /// # Errors
    ///
    /// Backend failures, or a row that no longer parses.
    pub async fn bill_item_answers(
        &mut self,
        item: PlannedItemId,
    ) -> Result<Vec<BillItemAnswer>, StoreError> {
        read(&mut self.tx, Some(item)).await
    }

    /// Writes what is said of an item, in the place of what was said of that before. That it ended
    /// is written once its schedule says so: the end is taken back only while no other schedule is
    /// written.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist.
    pub async fn put_bill_item_answer(&mut self, one: &BillItemAnswer) -> Result<(), StoreError> {
        let had_end_on = match one.said {
            BillItemSaid::Ended { had_end_on, .. } => had_end_on,
            BillItemSaid::PaidOutside => None,
        };
        sqlx::query(
            "INSERT INTO bill_item_answers (item_id, said, from_on, said_by_member, \
             said_by_agent, said_at, had_end_on, schedules) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, CASE ?2 WHEN 'ended' THEN \
             (SELECT COALESCE(MAX(seq), 0) FROM planned_item_schedules WHERE item_id = ?1) END) \
             ON CONFLICT (item_id, said) DO UPDATE SET from_on = excluded.from_on, \
             said_by_member = excluded.said_by_member, said_by_agent = excluded.said_by_agent, \
             said_at = excluded.said_at, had_end_on = excluded.had_end_on, \
             schedules = excluded.schedules",
        )
        .bind(one.item.to_string())
        .bind(one.said.as_str())
        .bind(one.from.to_string())
        .bind(one.by.member.to_string())
        .bind(one.by.agent.map(|agent| agent.to_string()))
        .bind(one.at.as_millisecond())
        .bind(had_end_on.map(|end| end.to_string()))
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Takes back what was `said` of `item`. The schedule stays as it is.
    ///
    /// # Errors
    ///
    /// `NotFound` when nobody said it; backend failures.
    pub async fn delete_bill_item_answer(
        &mut self,
        item: PlannedItemId,
        said: BillItemSaid,
    ) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM bill_item_answers WHERE item_id = ? AND said = ?")
            .bind(item.to_string())
            .bind(said.as_str())
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        expect_one(result.rows_affected())
    }
}
