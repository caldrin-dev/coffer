//! A settled month as answers about its bills: one on each date the item has in that month, by
//! the schedule the month reads, with the settlement's who and when. Both are kept until the
//! forecast reads the answers (bill matching design §12, §14).

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::bills::{BillAnswer, BillId, BillSaid};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::{CalendarMonth, PlanTerms};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use sqlx::{Connection as _, SqliteConnection};

use super::{BillAnswerRecord, SaidBy};
use crate::planned_items::{self, PlannedItemRecord};
use crate::settlements::{self, SettlementRecord};
use crate::{Store, StoreError, StoreTx};

/// Who the audit log says made the copy: nobody asked for it.
const COPIED_BY: &str = "system:bills";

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

/// Says what `record` settles of each date `item` has in its month, and returns how many it has.
/// Answers on dates the item no longer has stay as they were given.
pub(crate) async fn write(
    conn: &mut SqliteConnection,
    record: &SettlementRecord,
    item: &PlannedItemRecord,
) -> Result<i64, StoreError> {
    let mut dates = 0;
    for on in item.schedules.occurrences_in(record.month) {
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
        settle_bill(conn, &answer).await?;
        dates += 1;
    }
    Ok(dates)
}

/// Writes one answer of a settled month, unless somebody said of that very bill what settling
/// never says: that it is still owed, or that what was paid was all of it.
async fn settle_bill(
    conn: &mut SqliteConnection,
    record: &BillAnswerRecord,
) -> Result<(), StoreError> {
    let said_apart: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM bill_answers WHERE item_id = ? AND due_on = ? \
         AND said IN (?, ?))",
    )
    .bind(record.answer.bill.item.to_string())
    .bind(record.answer.bill.on.to_string())
    .bind(BillSaid::StillOwed.as_str())
    .bind(BillSaid::PaidInFull.as_str())
    .fetch_one(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    if said_apart {
        return Ok(());
    }
    super::put_answer(conn, record).await
}

/// Takes the settlement of `month` off the list an upgrade left to copy, now that its answers are
/// written.
pub(crate) async fn no_longer_waits(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    month: CalendarMonth,
) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM settlements_to_answer WHERE item_id = ? AND month = ?")
        .bind(item.to_string())
        .bind(month.to_string())
        .execute(conn)
        .await
        .map_err(StoreError::from_sqlx)?;
    Ok(())
}

/// What the copy made of the settlements that waited for it.
#[derive(Default)]
struct Copied {
    settlements: i64,
    answers: i64,
    without_a_date: i64,
    not_a_bill: i64,
    unreadable: i64,
}

impl Copied {
    /// Whether the copy wrote anything.
    fn changed(&self) -> bool {
        self.settlements + self.without_a_date + self.not_a_bill > 0
    }
}

/// What one settlement became.
enum Outcome {
    Answered(i64),
    /// No answer, and why, as `settlements_to_answer.gives_none` says it.
    None(&'static str),
}

const NO_DATE: &str = "no_date";
const NOT_A_BILL: &str = "not_a_bill";

/// Copies into answers the settlements an upgrade left to copy, in one transaction with its audit
/// entry: stopped half-way, the next opening does it. The settlements stay as they are. One that
/// can't be read stays on the list for the next opening, and one that gives no answer stays on it
/// with the reason, for whoever removes the old table (design §14, step 10).
pub(crate) async fn copy_waiting(store: &Store, now: Timestamp) -> Result<(), StoreError> {
    const WAITING: &str =
        "SELECT EXISTS (SELECT 1 FROM settlements_to_answer WHERE gives_none IS NULL)";
    // Without the write lock, which another process may hold: there is nearly always nothing.
    let waiting: bool = sqlx::query_scalar(WAITING)
        .fetch_one(&store.pool)
        .await
        .map_err(StoreError::from_sqlx)?;
    if !waiting {
        return Ok(());
    }
    let today = TimeZone::UTC.to_datetime(now).date();
    let this_month = CalendarMonth::of(today).map_err(StoreError::backend)?;
    let mut tx = store.begin().await?;
    let mut copied = Copied::default();
    for record in settlements::waiting_for_answers(&mut tx.tx).await? {
        match copy_one(&mut tx, record, this_month).await {
            Ok(Outcome::Answered(answers)) => {
                copied.settlements += 1;
                copied.answers += answers;
            }
            Ok(Outcome::None(NOT_A_BILL)) => copied.not_a_bill += 1,
            Ok(Outcome::None(_)) => copied.without_a_date += 1,
            // The database itself failed, which says nothing of the row.
            Err(fault) if fault.is_database_fault() => return Err(fault),
            Err(_) => copied.unreadable += 1,
        }
    }
    if copied.changed() {
        tx.append_audit(now, &audit_entry(&copied)).await?;
    }
    tx.commit().await?;
    if copied.unreadable > 0 {
        tracing::warn!(
            count = copied.unreadable,
            "settled months that can't be read are not answers yet; the next start tries again"
        );
    }
    Ok(())
}

/// Copies one settlement, whole or not at all.
async fn copy_one(
    tx: &mut StoreTx,
    record: Result<SettlementRecord, StoreError>,
    this_month: CalendarMonth,
) -> Result<Outcome, StoreError> {
    let record = record?;
    let mut whole = tx.tx.begin().await.map_err(StoreError::from_sqlx)?;
    let item = planned_items::fetch(&mut whole, record.item, record.month).await?;
    let terms = PlanTerms {
        schedules: &item.schedules,
        versions: &item.versions,
    };
    // One of a month that is a budget's or income's says nothing (spec §8.9 R9a).
    let outcome = if terms.may_settle(record.month, this_month) {
        match write(&mut whole, &record, &item).await? {
            0 => Outcome::None(NO_DATE),
            answers => Outcome::Answered(answers),
        }
    } else {
        Outcome::None(NOT_A_BILL)
    };
    match outcome {
        Outcome::Answered(_) => no_longer_waits(&mut whole, record.item, record.month).await?,
        Outcome::None(why) => {
            sqlx::query(
                "UPDATE settlements_to_answer SET gives_none = ? WHERE item_id = ? AND month = ?",
            )
            .bind(why)
            .bind(record.item.to_string())
            .bind(record.month.to_string())
            .execute(&mut *whole)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
    }
    whole.commit().await.map_err(StoreError::from_sqlx)?;
    Ok(outcome)
}

/// Counts only: whose settlements they were is in the entries that made them.
fn audit_entry(copied: &Copied) -> AuditEntry {
    AuditEntry {
        actor: AuditActor::System {
            reason: COPIED_BY.to_owned(),
        },
        action: "bill_answers.copy".to_owned(),
        entity_type: "database".to_owned(),
        entity_id: "settlements".to_owned(),
        changes: AuditChanges::new()
            .set("settlements", copied.settlements)
            .set("answers", copied.answers)
            .set("without_a_date", copied.without_a_date)
            .set("not_a_bill", copied.not_a_bill)
            .set("unreadable", copied.unreadable),
    }
}
