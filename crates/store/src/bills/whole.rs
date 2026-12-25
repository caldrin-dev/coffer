//! The bills of which a member said that what was paid was all of it, over the writes of an agent
//! (bill matching design §6). [`Store::begin_for`](crate::Store::begin_for) has them read before an
//! agent writes anything, and [`StoreTx::commit`] has them compared once its payments are matched.
//! Whether a bill is paid is the matcher's to say, as only the domain's rules know.

use coffer_domain::bills::{BillId, BillSaid};
use coffer_domain::identity::Actor;
use coffer_domain::ids::TransactionId;

use crate::{StoreError, StoreTx};

/// A bill of which a member said that what was paid was all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeBill {
    pub bill: BillId,
    /// The payments that pay it. With none it is open, whatever was said of it.
    pub paid_by: Vec<TransactionId>,
}

/// Bills a member closed that an agent's write would open again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedBills {
    /// As they were before the write: never none.
    pub bills: Vec<WholeBill>,
    /// Whether the agent reads every account, and so may be told which bills these are.
    pub may_be_named: bool,
}

impl OpenedBills {
    /// Whether `transaction` pays one of them.
    #[must_use]
    pub fn are_paid_by(&self, transaction: TransactionId) -> bool {
        let mut bills = self.bills.iter();
        bills.any(|one| one.paid_by.contains(&transaction))
    }
}

/// The agent a transaction is for, and the bills members had closed as it began.
#[derive(Debug)]
pub(crate) struct BeforeAgent {
    actor: Actor,
    bills: Vec<WholeBill>,
}

impl StoreTx {
    /// The bills of which a member said themselves that what was paid was all of it, by item and
    /// then date. One that can't be read is left out: its item can't be matched either.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn bills_said_whole(&mut self) -> Result<Vec<BillId>, StoreError> {
        let rows = sqlx::query(
            "SELECT item_id, due_on FROM bill_answers \
             WHERE said = ? AND said_by_agent IS NULL ORDER BY item_id, due_on",
        )
        .bind(BillSaid::PaidInFull.as_str())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(rows
            .iter()
            .filter_map(|row| super::bill(row).ok())
            .collect())
    }

    /// Notes how the bills that members closed stand before `actor`, an agent, writes anything.
    pub(crate) async fn note_whole_bills(&mut self, actor: Actor) -> Result<(), StoreError> {
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(());
        };
        let bills = matcher.whole_bills(self).await?;
        if bills.iter().any(|one| !one.paid_by.is_empty()) {
            self.before_agent = Some(BeforeAgent { actor, bills });
        }
        Ok(())
    }

    /// Refuses an agent's write that opens a bill a member closed.
    pub(crate) async fn check_whole_bills(&mut self) -> Result<(), StoreError> {
        let Some(before) = self.before_agent.take() else {
            return Ok(());
        };
        let Some(matcher) = self.matcher.get().cloned() else {
            return Ok(());
        };
        matcher.keep_whole(self, &before.actor, &before.bills).await
    }
}
