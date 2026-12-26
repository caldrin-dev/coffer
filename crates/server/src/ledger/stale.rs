//! The one refusal of a change decided on a revision that is no longer the one there: what it
//! says, and what it lists as `stale` in the problem's body.

use coffer_domain::ids::{PlannedItemId, TransactionId};

use crate::http::problem::{StaleKind, StaleThing};

/// What isn't as its caller read it any more. Made only once the caller is known to have access to
/// each thing it names: they are shown.
#[derive(Debug, thiserror::Error)]
pub enum Stale {
    #[error(
        "transaction {0} has changed since the revision you sent: read it again, look at what \
         it says now, and send the revision it has then"
    )]
    Transaction(TransactionId),
    /// Both transactions of a merge. The words name the first, as when it alone has changed.
    #[error("{}", Self::Transaction(*.target))]
    BothMerged {
        target: TransactionId,
        duplicate: TransactionId,
    },
    /// The bills of a planned item, or what was said of them.
    #[error(
        "the bills of this item changed since the revision you sent: read them again, decide \
         again, and send the revision they have then"
    )]
    Bills(PlannedItemId),
    /// Whom the bills of a planned item pay, or their mark.
    #[error(
        "the names of this bill changed since the revision you sent: read them again, decide \
         again, and send the revision they have then"
    )]
    BillNames(PlannedItemId),
}

impl Stale {
    /// Each thing that changed, as the problem's body lists it.
    pub(super) fn things(&self) -> Vec<StaleThing> {
        let transaction = |id: &TransactionId| StaleThing::new(StaleKind::Transaction, id);
        match self {
            Self::Transaction(id) => vec![transaction(id)],
            Self::BothMerged { target, duplicate } => {
                vec![transaction(target), transaction(duplicate)]
            }
            Self::Bills(item) | Self::BillNames(item) => {
                vec![StaleThing::new(StaleKind::PlanItem, item)]
            }
        }
    }
}
