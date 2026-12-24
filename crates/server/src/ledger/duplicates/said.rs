//! What a merge does to what was said of the duplicate's bills (bill matching design §7). It goes
//! with the merge, unless the one kept says something that can't stand beside it, or pays less
//! than its links say.

use coffer_domain::bills::Weight;
use coffer_domain::identity::{Actor, Via};
use coffer_domain::policy::{AccountAccess, AccountLevel, authorize_account};
use coffer_store::{StoreTx, TransactionRecord};

use super::LedgerError;
use crate::bills::SaidOfBills;
use crate::http::problem::ProblemCode;

/// The one kept can't hold what was said of the duplicate, whatever else that one has.
pub(crate) const MERGE_CUTS_SAID: &str = "somebody said which bill the duplicate paid, or that it \
     isn't an item's, and the one kept says otherwise or pays less than that: set \
     discard_duplicate_state to discard what it can't hold, with whatever else the duplicate has \
     of its own";
const MERGE_MEMBER_SAID: &str = "a member said which bill the duplicate paid, or that it isn't an \
     item's, the one kept says otherwise or pays less than that, and an agent can't discard a \
     member's word";
/// Such a token discards only what it read, and no transaction it reads shows its bills.
const MERGE_SAID_UNREAD: &str = "somebody said which bill the duplicate paid, or that it isn't an \
     item's, the one kept says otherwise or pays less than that, and a token without `everything` \
     can't discard it: ask a member to merge them";

/// Whether merging `duplicate` into `target` drops or cuts what somebody said of its bills, which
/// then has to be agreed to. `takes_fields` is whether the one kept shows the duplicate's amount
/// from then on.
///
/// # Errors
///
/// [`LedgerError::Conflict`] when it does and `actor` may not agree to it; storage failures.
pub(super) async fn is_cut(
    tx: &mut StoreTx,
    actor: &Actor,
    access: &AccountAccess,
    (target, duplicate): (&TransactionRecord, &TransactionRecord),
    takes_fields: bool,
) -> Result<bool, LedgerError> {
    let will_show = if takes_fields { duplicate } else { target };
    let pays = will_show.amount_minor.saturating_neg();
    let own = SaidOfBills::read(tx, target.id).await?;
    let said = SaidOfBills::read(tx, duplicate.id).await?;
    let Some(lost) = said.beside(&own, pays).lost else {
        return Ok(false);
    };
    let refused = if lost == Weight::Member && matches!(actor.via, Via::Agent { .. }) {
        MERGE_MEMBER_SAID
    } else if authorize_account(actor, access, target.account, AccountLevel::Write).is_err() {
        MERGE_SAID_UNREAD
    } else {
        return Ok(true);
    };
    Err(LedgerError::Conflict(ProblemCode::MergeConflict, refused))
}
