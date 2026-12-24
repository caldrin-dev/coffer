//! A settled month as answers about its bills: one on each date the item has in that month, by
//! the schedule the month reads, with the settlement's who and when. Both are kept until the
//! forecast reads the answers (bill matching design §12, §14).

use coffer_domain::bills::{BillAnswer, BillId, BillSaid};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::{CalendarMonth, PlanSchedules};
use sqlx::{SqliteConnection, SqlitePool};

use super::{BillAnswerRecord, SaidBy, put_answer};
use crate::StoreError;
use crate::planned_items;
use crate::settlements::{self, SettlementRecord};

/// Takes back the answers a settlement of `month` gives. "That was all of it" and "still owed" are
/// never a settlement's, and stay.
pub(crate) async fn take_back(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    month: CalendarMonth,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM bill_answers WHERE item_id = ? AND substr(due_on, 1, 7) = ? \
         AND said IN (?, ?)",
    )
    .bind(item.to_string())
    .bind(month.to_string())
    .bind(BillSaid::PaidAnotherWay.as_str())
    .bind(BillSaid::Skipped.as_str())
    .execute(conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    Ok(())
}

/// Makes the answers of the month `record` settles what it says, on the dates `schedules` gives.
pub(crate) async fn write(
    conn: &mut SqliteConnection,
    record: &SettlementRecord,
    schedules: &PlanSchedules,
) -> Result<(), StoreError> {
    take_back(conn, record.item, record.month).await?;
    for on in schedules.occurrences_in(record.month) {
        let answer = BillAnswerRecord {
            answer: BillAnswer {
                bill: BillId {
                    item: record.item,
                    on,
                },
                said: record.kind.into(),
            },
            by: SaidBy {
                member: record.member,
                agent: record.agent,
            },
            at: record.settled_at,
        };
        put_answer(conn, &answer).await?;
    }
    Ok(())
}

/// Copies into answers the settlements an upgrade left to copy, all or none: stopped half-way, the
/// next opening does it. The settlements stay as they are.
pub(crate) async fn copy_waiting(pool: &SqlitePool) -> Result<(), StoreError> {
    const WAITING: &str = "SELECT EXISTS (SELECT 1 FROM settlements_to_answer)";
    // Without the write lock, which another process may hold: there is nearly always nothing.
    let waiting: bool = sqlx::query_scalar(WAITING)
        .fetch_one(pool)
        .await
        .map_err(StoreError::from_sqlx)?;
    if !waiting {
        return Ok(());
    }
    let mut tx = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(StoreError::from_sqlx)?;
    let mut schedules: Option<(PlannedItemId, PlanSchedules)> = None;
    // By item, so that each is read once.
    for record in settlements::waiting_for_answers(&mut tx).await? {
        let of_item = match schedules.take() {
            Some((item, held)) if item == record.item => held,
            _ => {
                planned_items::fetch(&mut tx, record.item, record.month)
                    .await?
                    .schedules
            }
        };
        write(&mut tx, &record, &of_item).await?;
        schedules = Some((record.item, of_item));
    }
    sqlx::query("DELETE FROM settlements_to_answer")
        .execute(&mut *tx)
        .await
        .map_err(StoreError::from_sqlx)?;
    tx.commit().await.map_err(StoreError::from_sqlx)
}
