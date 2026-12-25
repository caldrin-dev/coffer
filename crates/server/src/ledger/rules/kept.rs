//! The payments that an agent leaves as they are when it runs a rule or takes one back: each pays a
//! bill of which a member said that what was paid was all of it, and the change would open that bill
//! (bill matching design §6). The commit refuses a batch whole, so the batch goes on without them.

use std::collections::BTreeSet;

use coffer_domain::ids::TransactionId;

use crate::ledger::LedgerError;

/// The transactions of one write, less those that its commit refused.
pub(super) struct Batch {
    pub(super) ids: Vec<TransactionId>,
    kept: BTreeSet<TransactionId>,
}

impl Batch {
    pub(super) fn of(ids: impl IntoIterator<Item = TransactionId>) -> Self {
        Self {
            ids: ids.into_iter().collect(),
            kept: BTreeSet::new(),
        }
    }

    /// Leaves out those that pay the bills which `refused` says would be opened.
    ///
    /// # Errors
    ///
    /// `refused` itself if it is about anything else, or if none of the batch pays them: without
    /// them it would only be refused again.
    pub(super) fn leave_out(&mut self, refused: LedgerError) -> Result<(), LedgerError> {
        let LedgerError::OpensBill(opened) = &refused else {
            return Err(refused);
        };
        let had = self.ids.len();
        let paying = self.ids.extract_if(.., |one| opened.are_paid_by(*one));
        self.kept.extend(paying);
        if self.ids.len() == had {
            return Err(refused);
        }
        Ok(())
    }

    /// Those left out.
    pub(super) fn into_kept(self) -> BTreeSet<TransactionId> {
        self.kept
    }

    /// How many were left out.
    pub(super) fn count_kept(&self) -> u32 {
        u32::try_from(self.kept.len()).unwrap_or(u32::MAX)
    }
}
