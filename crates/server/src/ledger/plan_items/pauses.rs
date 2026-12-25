//! Pausing an item and taking it up again, as the months its bills aren't owed for (bill matching
//! design §7).

use coffer_domain::audit::AuditChanges;
use coffer_domain::ids::PlannedItemId;
use coffer_domain::plan::CalendarMonth;
use coffer_store::StoreTx;

use crate::ledger::LedgerError;

/// Writes the pause of `item` that begins in `month`, or ends in it when it becomes `active`, and
/// returns `audited` with the months this decides.
///
/// A coffer older than the pauses changes an item without writing any. When what is written
/// disagrees with the item for that, only months known to have been paused are forgiven, and the
/// entry says which months are owed instead, or that the start of the pause isn't known.
///
/// # Errors
///
/// Storage failures.
pub(super) async fn record(
    tx: &mut StoreTx,
    item: PlannedItemId,
    (month, act): (CalendarMonth, coffer_store::BillPauseAct),
    active: bool,
    audited: AuditChanges,
) -> Result<AuditChanges, LedgerError> {
    let (pause, from, through) = if active {
        let Some(ended) = tx.end_bill_pause(item, month, Some(act)).await? else {
            return Ok(audited.set("pause_start_unknown", true));
        };
        (Some(ended), "not_owed_from", "not_owed_through")
    } else {
        let left_open = tx.begin_bill_pause(item, month, act).await?;
        (left_open, "owed_again_from", "owed_again_through")
    };
    Ok(match pause.and_then(|pause| pause.months()) {
        Some((first, last)) => audited
            .set(from, first.to_string())
            .set(through, last.to_string()),
        None => audited,
    })
}
