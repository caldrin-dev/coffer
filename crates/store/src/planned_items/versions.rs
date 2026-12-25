//! The versions of a planned item (money redesign §10.3): its amount, direction, category,
//! spending kind and tier by month. A version is only ever appended, and only from this month
//! or next, so the store has no way to change what a past month reads.

use std::collections::HashMap;

use coffer_domain::ids::{CategoryId, PlannedItemId};
use coffer_domain::money::{Currency, Money};
use coffer_domain::plan::{
    CalendarMonth, EffectiveFrom, PlanDirection, PlanError, PlanItemType, PlanSchedule, PlanTier,
    PlanValues, PlanVersion, PlanVersions, ScheduleChange, spending_applies, validate_amount,
};
use jiff::civil::Date;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqliteConnection};

use super::schedule_from_row;
use crate::convert::{corrupt, parsed, parsed_opt, text};
use crate::{StoreError, StoreTx};

macro_rules! columns {
    () => {
        "item_id, seq, effective_from, written_on, amount_minor, currency, direction, \
         category_id, spending, tier"
    };
}

/// A row of `planned_item_versions` as the item it belongs to and the version it holds.
fn version_from_row(row: &SqliteRow) -> Result<(PlannedItemId, PlanVersion), StoreError> {
    let amount = Money {
        minor_units: row.try_get("amount_minor").map_err(StoreError::from_sqlx)?,
        currency: Currency::parse(&text(row, "currency")?).map_err(StoreError::backend)?,
    };
    let seq: i64 = row.try_get("seq").map_err(StoreError::from_sqlx)?;
    let version = PlanVersion {
        seq: u32::try_from(seq).map_err(|_| corrupt("plan version number out of range"))?,
        effective_from: parsed(row, "effective_from")?,
        written_on: parsed::<Date>(row, "written_on")?,
        values: PlanValues {
            amount,
            direction: parsed(row, "direction")?,
            category: parsed::<CategoryId>(row, "category_id")?,
            spending: parsed_opt(row, "spending")?,
            tier: parsed_opt(row, "tier")?,
        },
    };
    Ok((parsed(row, "item_id")?, version))
}

/// The history of every item, by item.
pub(super) async fn load_all(
    conn: &mut SqliteConnection,
) -> Result<HashMap<PlannedItemId, Vec<PlanVersion>>, StoreError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM planned_item_versions ORDER BY item_id, seq"
    ))
    .fetch_all(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    let mut by_item: HashMap<PlannedItemId, Vec<PlanVersion>> = HashMap::new();
    for row in &rows {
        let (item, version) = version_from_row(row)?;
        by_item.entry(item).or_default().push(version);
    }
    Ok(by_item)
}

/// The history of one item.
pub(super) async fn load_one(
    conn: &mut SqliteConnection,
    id: PlannedItemId,
) -> Result<Vec<PlanVersion>, StoreError> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM planned_item_versions WHERE item_id = ? ORDER BY seq"
    ))
    .bind(id.to_string())
    .fetch_all(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    rows.iter()
        .map(|row| version_from_row(row).map(|(_, version)| version))
        .collect()
}

/// The history as a whole, refusing one that is empty or any row that doesn't fit the item's
/// schedule, as the table's own checks can't see the item's type.
pub(super) fn checked(
    rows: Vec<PlanVersion>,
    schedule: &PlanSchedule,
) -> Result<PlanVersions, StoreError> {
    for row in &rows {
        check_values(&row.values, schedule).map_err(corrupt)?;
    }
    PlanVersions::new(rows).map_err(StoreError::backend)
}

/// Whether `values` fit an item on `schedule`: an amount in range, a spending kind on a
/// recurring outflow only, a tier on an outflow only and saving toward on a goal only.
pub(super) fn check_values(
    values: &PlanValues,
    schedule: &PlanSchedule,
) -> Result<(), &'static str> {
    validate_amount(values.amount).map_err(|_| "plan version amount out of range")?;
    schedule
        .validate(values.direction)
        .map_err(|_| "plan version direction does not fit the schedule")?;
    if values.spending.is_some() != spending_applies(values.direction, schedule) {
        return Err("plan version spending does not fit the item's type");
    }
    let goal = schedule.item_type() == PlanItemType::Goal;
    if values.tier.is_some() != (values.direction == PlanDirection::Outflow) {
        return Err("plan version tier does not fit its direction");
    }
    if values.tier.is_some() && (values.tier == Some(PlanTier::SavingToward)) != goal {
        return Err("plan version tier does not fit the item's type");
    }
    Ok(())
}

pub(super) fn invalid(error: PlanError) -> StoreError {
    match error {
        PlanError::ScheduleChangeNeedsRecurring => {
            StoreError::Invalid("only a recurring item's schedule changes by month")
        }
        PlanError::PastVersion => {
            StoreError::Invalid("only this month's or next month's plan can change")
        }
        PlanError::NextMonthNeedsRecurring => {
            StoreError::Invalid("only a recurring item can change from next month")
        }
        other => StoreError::backend(other),
    }
}

/// The month an item's first version takes effect from: that of its anchor.
pub(super) fn first_month(schedule: &PlanSchedule) -> Result<CalendarMonth, StoreError> {
    let day = match *schedule {
        PlanSchedule::Recurring { anchor_on, .. } => anchor_on,
        PlanSchedule::OneOff { on } => on,
        PlanSchedule::Goal { start_on, .. } => start_on,
    };
    CalendarMonth::of(day).map_err(StoreError::backend)
}

/// Writes `version`. A bill stays marked approximate as it was in that month until now, since no
/// change of its values says otherwise, and what isn't a bill can't be.
pub(super) async fn insert(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    version: &PlanVersion,
) -> Result<(), StoreError> {
    insert_marked(conn, item, version, None).await
}

/// Writes `version` as [`insert`] does, or with the mark `approximate` if one is given.
async fn insert_marked(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    version: &PlanVersion,
    approximate: Option<bool>,
) -> Result<(), StoreError> {
    let values = &version.values;
    sqlx::query(
        "INSERT INTO planned_item_versions (item_id, seq, effective_from, written_on, \
         amount_minor, currency, direction, category_id, spending, tier, is_approximate) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
         CASE WHEN ?7 = 'outflow' AND ?9 IS NOT 'budget' THEN coalesce(?11, \
         (SELECT is_approximate FROM planned_item_versions \
          WHERE item_id = ?1 AND effective_from <= ?3 ORDER BY seq DESC LIMIT 1), 0) \
         ELSE 0 END)",
    )
    .bind(item.to_string())
    .bind(i64::from(version.seq))
    .bind(version.effective_from.to_string())
    .bind(version.written_on.to_string())
    .bind(values.amount.minor_units)
    .bind(values.amount.currency.as_str())
    .bind(values.direction.as_str())
    .bind(values.category.to_string())
    .bind(
        values
            .spending
            .map(coffer_domain::plan::PlanSpending::as_str),
    )
    .bind(values.tier.map(PlanTier::as_str))
    .bind(approximate)
    .execute(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    Ok(())
}

impl StoreTx {
    /// Marks an item approximate from the month `from` on, or no longer so, whatever its amount is
    /// in each month. The values of no month change, a past one's neither: each is written once
    /// more with the mark. A month in which the item is no bill takes none.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist and a row that no longer parses.
    pub async fn mark_approximate(
        &mut self,
        id: PlannedItemId,
        today: Date,
        from: CalendarMonth,
        approximate: bool,
    ) -> Result<(), StoreError> {
        let rows = load_one(&mut self.tx, id).await?;
        let versions = PlanVersions::new(rows).map_err(StoreError::backend)?;
        let later = versions.timeline().into_iter().filter_map(|one| {
            let starts = one.span.from.filter(|starts| *starts > from)?;
            Some((starts, one.version.values))
        });
        let all = std::iter::once((from, *versions.in_force(from))).chain(later);
        for (seq, (effective_from, values)) in (versions.next_seq()..).zip(all) {
            let version = PlanVersion {
                seq,
                effective_from,
                written_on: today,
                values,
            };
            insert_marked(&mut self.tx, id, &version, Some(approximate)).await?;
        }
        Ok(())
    }

    /// Append a version of a planned item's values, effective from this month or next as
    /// `from` says (`today` being the household's day). A version planned from next month and
    /// not yet in force is replaced for that month by this one. There is no way to write, change
    /// or delete a version for a past month.
    ///
    /// # Errors
    ///
    /// `NotFound` if the item does not exist; `Invalid` for a month that is not this one or
    /// next, next month for an item that isn't recurring, or values that don't fit the item's
    /// schedule; backend failures, including a
    /// category that does not exist.
    pub async fn add_plan_version(
        &mut self,
        id: PlannedItemId,
        today: Date,
        from: EffectiveFrom,
        values: PlanValues,
    ) -> Result<PlanVersion, StoreError> {
        let schedule = self.first_schedule(id).await?;
        let effective_from = from.resolve(today, schedule.item_type()).map_err(invalid)?;
        self.append_version(id, today, effective_from, values, &schedule)
            .await
    }

    /// Append a version for `starts`, a month a schedule or a version of the item already waits
    /// for. It may be later than next month: a budget waits for its new schedule's first date, and
    /// a change of zone can take the household back a month.
    ///
    /// # Errors
    ///
    /// As [`Self::add_plan_version`], and `Invalid` for a past month or one nothing of the item
    /// starts in.
    pub async fn add_waiting_plan_version(
        &mut self,
        id: PlannedItemId,
        today: Date,
        starts: CalendarMonth,
        values: PlanValues,
    ) -> Result<PlanVersion, StoreError> {
        let schedule = self.first_schedule(id).await?;
        let (awaited,): (bool,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM planned_item_schedules \
             WHERE item_id = ?1 AND starts_in = ?2) \
             OR EXISTS (SELECT 1 FROM planned_item_versions \
             WHERE item_id = ?1 AND effective_from = ?2)",
        )
        .bind(id.to_string())
        .bind(starts.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        if !awaited || starts.first_day() < today.first_of_month() {
            return Err(StoreError::Invalid(
                "nothing of the item waits for that month",
            ));
        }
        self.append_version(id, today, starts, values, &schedule)
            .await
    }

    /// The schedule an item began with and every change of it, in the order they were written.
    /// `None` for one whose schedule never changed.
    ///
    /// # Errors
    ///
    /// Backend failures, including an item that does not exist and a row that no longer parses.
    pub async fn plan_schedule_history(
        &mut self,
        id: PlannedItemId,
    ) -> Result<Option<(PlanSchedule, Vec<ScheduleChange>)>, StoreError> {
        let changes = super::schedules::load_one(&mut self.tx, id).await?;
        if changes.is_empty() {
            return Ok(None);
        }
        Ok(Some((self.first_schedule(id).await?, changes)))
    }

    async fn first_schedule(&mut self, id: PlannedItemId) -> Result<PlanSchedule, StoreError> {
        let row = sqlx::query(
            "SELECT item_type, every, unit, anchor_on, end_on, one_off_on, goal_start_on, \
             goal_due_on, goal_completed FROM planned_items WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?
        .ok_or(StoreError::NotFound)?;
        schedule_from_row(&row)
    }

    async fn append_version(
        &mut self,
        id: PlannedItemId,
        today: Date,
        effective_from: CalendarMonth,
        values: PlanValues,
        schedule: &PlanSchedule,
    ) -> Result<PlanVersion, StoreError> {
        check_values(&values, schedule).map_err(StoreError::Invalid)?;
        let (next,): (i64,) = sqlx::query_as(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM planned_item_versions WHERE item_id = ?",
        )
        .bind(id.to_string())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let version = PlanVersion {
            seq: u32::try_from(next).map_err(|_| corrupt("plan version number out of range"))?,
            effective_from,
            written_on: today,
            values,
        };
        insert(&mut self.tx, id, &version).await?;
        Ok(version)
    }
}
