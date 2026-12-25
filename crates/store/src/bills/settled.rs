//! A settled month as answers about its bills: one on each date the item has in that month, by
//! the schedule the month reads, with the settlement's who and when. Both are kept until the
//! forecast reads the answers (bill matching design §12, §14).

use coffer_domain::audit::{AuditActor, AuditChanges, AuditEntry};
use coffer_domain::bills::{BillAnswer, BillId, BillSaid};
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::{CalendarMonth, PlanTerms, SettlementKind};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::SqliteConnection;

use super::{BillAnswerRecord, SaidBy};
use crate::open_tx::Part;
use crate::planned_items::{self, PlannedItemRecord};
use crate::settlements::{self, SettlementRecord};
use crate::{RunsThrough, Store, StoreError, StoreTx};

/// Who the audit log says made the copy: nobody asked for it.
const COPIED_BY: &str = "system:bills";

/// Takes back the answers the settlement `month` has gave. Those of an earlier one, which a change
/// of plan ended or which this one replaced, and what somebody said of one bill, stay.
pub(crate) async fn take_back(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    month: CalendarMonth,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM bill_answers WHERE item_id = ? AND substr(due_on, 1, 7) = ? \
         AND of_settlement = 1",
    )
    .bind(item.to_string())
    .bind(month.to_string())
    .execute(conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    Ok(())
}

/// Before the settlement `month` has ends or is replaced: its answers stay as they were given, and
/// no later settlement takes them back. One an upgrade couldn't make answers of keeps what it
/// said, by whom and when on the list of those, unless an earlier one is kept there.
pub(crate) async fn let_go(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    month: CalendarMonth,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE bill_answers SET of_settlement = 0 \
         WHERE item_id = ? AND substr(due_on, 1, 7) = ? AND of_settlement = 1",
    )
    .bind(item.to_string())
    .bind(month.to_string())
    .execute(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    sqlx::query(
        "UPDATE settlements_to_answer SET gives_none = coalesce(gives_none, 'ended'), \
         kind = settled.kind, settled_by_member = settled.settled_by_member, \
         settled_by_agent = settled.settled_by_agent, settled_at = settled.settled_at \
         FROM planned_item_settlements AS settled \
         WHERE settled.item_id = settlements_to_answer.item_id \
         AND settled.month = settlements_to_answer.month AND settlements_to_answer.kind IS NULL \
         AND settlements_to_answer.item_id = ? AND settlements_to_answer.month = ?",
    )
    .bind(item.to_string())
    .bind(month.to_string())
    .execute(conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    Ok(())
}

/// Says what `record` settles of each date `item` has in its month, and returns how many it has.
/// Answers on dates the item no longer has stay as they were given. `is_copy` when the month was
/// settled some time ago: what was said of a date since then is the last word on it, and stays.
pub(crate) async fn write(
    conn: &mut SqliteConnection,
    record: &SettlementRecord,
    item: &PlannedItemRecord,
    is_copy: bool,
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
        settle_bill(conn, &answer, is_copy).await?;
        dates += 1;
    }
    Ok(dates)
}

impl StoreTx {
    /// Whether settling a month whose bills of `item` are due on `dates` would write over what a
    /// member said of one themselves. What settling never says stays, whoever said it.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn settling_replaces_a_members_answer(
        &mut self,
        item: PlannedItemId,
        dates: &[Date],
    ) -> Result<bool, StoreError> {
        for on in dates {
            let is_said: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM bill_answers WHERE item_id = ? AND due_on = ? \
                 AND said_by_agent IS NULL AND said NOT IN (?, ?))",
            )
            .bind(item.to_string())
            .bind(on.to_string())
            .bind(BillSaid::StillOwed.as_str())
            .bind(BillSaid::PaidInFull.as_str())
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
            if is_said {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether settling a month as `kind`, whose bills of `item` are due on `dates`, would change
    /// no answer: each has the one it gives, or one that settling leaves.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn bills_say_settled(
        &mut self,
        item: PlannedItemId,
        dates: &[Date],
        kind: SettlementKind,
    ) -> Result<bool, StoreError> {
        for on in dates {
            let says_so: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM bill_answers WHERE item_id = ? AND due_on = ? \
                 AND said IN (?, ?, ?))",
            )
            .bind(item.to_string())
            .bind(on.to_string())
            .bind(BillSaid::StillOwed.as_str())
            .bind(BillSaid::PaidInFull.as_str())
            .bind(BillSaid::from(kind).as_str())
            .fetch_one(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
            if !says_so {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Writes one answer of a settled month, unless somebody said of that very bill what settling
/// never says: that it is still owed, or that what was paid was all of it. A copy leaves anything
/// said after the month was settled too.
async fn settle_bill(
    conn: &mut SqliteConnection,
    record: &BillAnswerRecord,
    is_copy: bool,
) -> Result<(), StoreError> {
    let stays: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM bill_answers WHERE item_id = ? AND due_on = ? \
         AND (said IN (?, ?) OR (? AND said_at > ?)))",
    )
    .bind(record.answer.bill.item.to_string())
    .bind(record.answer.bill.on.to_string())
    .bind(BillSaid::StillOwed.as_str())
    .bind(BillSaid::PaidInFull.as_str())
    .bind(is_copy)
    .bind(record.at.as_millisecond())
    .fetch_one(&mut *conn)
    .await
    .map_err(StoreError::from_sqlx)?;
    if stays {
        return Ok(());
    }
    super::put_answer(conn, record, true).await
}

/// Takes the settlement `month` has off the list an upgrade left to copy, now that its answers are
/// written or a person took it back. One that ended or was replaced stays on it.
pub(crate) async fn no_longer_waits(
    conn: &mut SqliteConnection,
    item: PlannedItemId,
    month: CalendarMonth,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM settlements_to_answer WHERE item_id = ? AND month = ? AND kind IS NULL",
    )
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

impl Store {
    /// Copies into answers the settlements an upgrade left to copy, in one transaction with its
    /// audit entry: stopped half-way, the next start does it. The settlements stay as they are. One
    /// that can't be read stays on the list for the next start, and one that gives no answer stays
    /// on it with the reason, for whoever removes the old table (design §14, step 10).
    ///
    /// `today` is the household's day, as its month decides what a one-off is read as. The server
    /// calls this as it starts, before a request can reach the database.
    ///
    /// # Errors
    ///
    /// Backend failures, but for a settlement, or a zone, that can't be read.
    pub async fn answer_old_settlements(
        &self,
        today: &RunsThrough,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        const WAITING: &str =
            "SELECT EXISTS (SELECT 1 FROM settlements_to_answer WHERE gives_none IS NULL)";
        // Without the write lock, which another process may hold: there is nearly always nothing.
        let waiting: bool = sqlx::query_scalar(WAITING)
            .fetch_one(&self.pool)
            .await
            .map_err(StoreError::from_sqlx)?;
        if !waiting {
            return Ok(());
        }
        let mut tx = self.begin().await?;
        let today = match today.day(&mut tx).await {
            Ok(today) => today,
            Err(fault) if fault.is_database_fault() => return Err(fault),
            Err(_) => {
                tracing::warn!(
                    "the household's time zone can't be read, so its settled months are not \
                     answers yet; the next start tries again"
                );
                return Ok(());
            }
        };
        let this_month = CalendarMonth::of(today).map_err(StoreError::backend)?;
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
}

/// Copies one settlement, whole or not at all.
async fn copy_one(
    tx: &mut StoreTx,
    record: Result<SettlementRecord, StoreError>,
    this_month: CalendarMonth,
) -> Result<Outcome, StoreError> {
    let record = record?;
    let mut part = Part::of(&mut tx.tx).begin().await?;
    let outcome = copy_in_part(part.connection(), &record, this_month).await;
    part.end(outcome.is_ok()).await?;
    outcome
}

async fn copy_in_part(
    conn: &mut SqliteConnection,
    record: &SettlementRecord,
    this_month: CalendarMonth,
) -> Result<Outcome, StoreError> {
    let item = planned_items::fetch(conn, record.item, record.month).await?;
    let terms = PlanTerms {
        schedules: &item.schedules,
        versions: &item.versions,
    };
    // One of a month that is a budget's or income's says nothing (spec §8.9 R9a).
    let outcome = if terms.may_settle(record.month, this_month) {
        match write(conn, record, &item, true).await? {
            0 => Outcome::None(NO_DATE),
            answers => Outcome::Answered(answers),
        }
    } else {
        Outcome::None(NOT_A_BILL)
    };
    match outcome {
        Outcome::Answered(_) => no_longer_waits(conn, record.item, record.month).await?,
        Outcome::None(why) => {
            sqlx::query(
                "UPDATE settlements_to_answer SET gives_none = ? WHERE item_id = ? AND month = ?",
            )
            .bind(why)
            .bind(record.item.to_string())
            .bind(record.month.to_string())
            .execute(conn)
            .await
            .map_err(StoreError::from_sqlx)?;
        }
    }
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
