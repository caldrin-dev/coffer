//! The schedules a recurring item took after its first, by month. One is only ever appended, and
//! only from this month or next, so the store has no way to move a past month's dates. The first
//! is in the item's own row.

use std::collections::HashMap;

use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::{
    EffectiveFrom, IntervalUnit, PlanError, PlanItemType, PlanSchedule, ScheduleChange,
};
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqliteConnection};

use super::versions::invalid;
use crate::convert::{corrupt, parsed, parsed_opt};
use crate::{StoreError, StoreTx};

macro_rules! columns {
    () => {
        "item_id, effective_from, every, unit, anchor_on, end_on"
    };
}

fn change_from_row(row: &SqliteRow) -> Result<(PlannedItemId, ScheduleChange), StoreError> {
    let every: i64 = row.try_get("every").map_err(StoreError::from_sqlx)?;
    let change = ScheduleChange {
        effective_from: parsed(row, "effective_from")?,
        schedule: PlanSchedule::Recurring {
            every: u16::try_from(every)
                .map_err(|_| corrupt("planned item interval out of range"))?,
            unit: parsed::<IntervalUnit>(row, "unit")?,
            anchor_on: parsed::<Date>(row, "anchor_on")?,
            end_on: parsed_opt(row, "end_on")?,
        },
    };
    Ok((parsed(row, "item_id")?, change))
}

/// The changes of every item, by item, in the order they were written.
pub(super) async fn load_all(
    conn: &mut SqliteConnection,
) -> Result<HashMap<PlannedItemId, Vec<ScheduleChange>>, StoreError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM planned_item_schedules ORDER BY item_id, seq"
    ))
    .fetch_all(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    let mut by_item: HashMap<PlannedItemId, Vec<ScheduleChange>> = HashMap::new();
    for row in &rows {
        let (item, change) = change_from_row(row)?;
        by_item.entry(item).or_default().push(change);
    }
    Ok(by_item)
}

/// The changes of one item, in the order they were written.
pub(super) async fn load_one(
    conn: &mut SqliteConnection,
    id: PlannedItemId,
) -> Result<Vec<ScheduleChange>, StoreError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM planned_item_schedules WHERE item_id = ? ORDER BY seq"
    ))
    .bind(id.to_string())
    .fetch_all(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    rows.iter()
        .map(|row| change_from_row(row).map(|(_, change)| change))
        .collect()
}

impl StoreTx {
    /// Append a schedule to a recurring item, effective from this month or next as `from` says
    /// (`today` being the household's day). One planned from next month and not yet in force is
    /// replaced by this one. There is no way to write, change or delete one for a past month.
    ///
    /// # Errors
    ///
    /// `Invalid` for a month that is not this one or next, or a schedule that isn't recurring;
    /// backend failures, including an item that does not exist or isn't recurring.
    pub async fn add_plan_schedule(
        &mut self,
        id: PlannedItemId,
        today: Date,
        from: EffectiveFrom,
        schedule: PlanSchedule,
    ) -> Result<(), StoreError> {
        let PlanSchedule::Recurring {
            every,
            unit,
            anchor_on,
            end_on,
        } = schedule
        else {
            return Err(invalid(PlanError::ScheduleChangeNeedsRecurring));
        };
        let effective_from = from
            .resolve(today, PlanItemType::Recurring)
            .map_err(invalid)?;
        sqlx::query(
            "INSERT INTO planned_item_schedules (item_id, seq, effective_from, written_on, \
             every, unit, anchor_on, end_on) \
             SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7 \
             FROM planned_item_schedules WHERE item_id = ?1",
        )
        .bind(id.to_string())
        .bind(effective_from.to_string())
        .bind(today.to_string())
        .bind(i64::from(every))
        .bind(unit.as_str())
        .bind(anchor_on.to_string())
        .bind(end_on.map(|end_on| end_on.to_string()))
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
