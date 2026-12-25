//! Whether the bills that members closed with "that was all of it" stay paid over an agent's write
//! (bill matching design §6). This looks at the bills alone, before the write and once its payments
//! are matched, so no way to open one needs to know that members' words are to be kept.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::BillState;
use coffer_domain::identity::Actor;
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::policy::AccountLevel;
use coffer_store::{BillPaymentScope, OpenedBills, StoreError, StoreTx, WholeBill};

use super::super::Matcher;
use super::super::input::{self, ReadItem};
use super::{Payments, Plan};
use crate::auth::{AccessResolver, AuthError};

impl Matcher {
    /// Every bill that a member closed so, with what pays it now. Costs one small read while there
    /// is none. A pause is read as if it weren't there: it frees nothing for good, so what pays the
    /// bill meanwhile matters as before.
    pub(in crate::bills) async fn read_whole(
        &self,
        tx: &mut StoreTx,
    ) -> Result<Vec<WholeBill>, StoreError> {
        let said = tx.bills_said_whole().await?;
        if said.is_empty() {
            return Ok(Vec::new());
        }
        let (day, month) = self.today(tx, self.clock.now()).await?;
        let touched = tx.bills_touched().await?;
        let (mut read, _) = input::read_items(tx, month, &touched).await?;
        let bills: BTreeSet<_> = said.iter().copied().collect();
        let links = || read.iter().flat_map(links);
        let paying = links().filter(|link| bills.contains(&link.bill));
        let paying: BTreeSet<TransactionId> = paying.map(|link| link.transaction).collect();
        // What else these payments pay is no part of what they pay of these bills.
        let paid = links().filter(|link| paying.contains(&link.transaction));
        let mut items: BTreeSet<PlannedItemId> = paid.map(|link| link.bill.item).collect();
        items.extend(said.iter().map(|bill| bill.item));
        read.retain(|one| items.contains(&item(one)));
        for one in &mut read {
            if let ReadItem::Whole(bills) = one {
                bills.item.active = true;
                bills.records.pauses.clear();
            }
        }

        let mut plan = Plan::new(read, day, BTreeSet::new());
        plan.links.retain(|link| paying.contains(&link.transaction));
        let paying: Vec<TransactionId> = paying.into_iter().collect();
        let mut payments = Payments::default();
        let scope = BillPaymentScope::These(&paying);
        payments.add(tx.payments_for_bills(scope).await?.rows);
        let stand = plan.bills(&mut payments);
        let whole = said.into_iter().map(|bill| {
            let paid = stand.get(bill).filter(|one| one.state == BillState::Paid);
            let links = paid.map_or(&[][..], |one| &one.payments);
            WholeBill {
                bill,
                paid_by: links.iter().map(|link| link.transaction).collect(),
            }
        });
        Ok(whole.collect())
    }

    /// Refuses the write of `agent` if a bill paid `before` isn't any more.
    ///
    /// # Errors
    ///
    /// [`StoreError::OpensBill`] with each such bill; storage failures.
    pub(in crate::bills) async fn still_whole(
        &self,
        tx: &mut StoreTx,
        agent: &Actor,
        before: &[WholeBill],
    ) -> Result<(), StoreError> {
        let after = self.read_whole(tx).await?;
        let bills = opened(before, &after);
        if bills.is_empty() {
            return Ok(());
        }
        let access = AccessResolver::resolve_in(tx, agent).await;
        let access = access.map_err(|error| match error {
            AuthError::Store(error) => error,
            _ => StoreError::Invalid("the agent's grants can't be read"),
        })?;
        Err(StoreError::OpensBill(OpenedBills {
            bills,
            may_be_named: access.sees_every_account(AccountLevel::Transactions),
        }))
    }
}

/// Those of `before` that were paid and aren't in `after`. A change of plan moves the bills of an
/// item to other days by their order and no agent takes a member's answer away, so the first there
/// was is the first there is.
fn opened(before: &[WholeBill], after: &[WholeBill]) -> Vec<WholeBill> {
    let mut now: BTreeMap<PlannedItemId, Vec<&WholeBill>> = BTreeMap::new();
    for one in after {
        now.entry(one.bill.item).or_default().push(one);
    }
    let mut places: BTreeMap<PlannedItemId, usize> = BTreeMap::new();
    let mut opened = Vec::new();
    for one in before {
        let place = places.entry(one.bill.item).or_default();
        let of_item = now.get(&one.bill.item);
        let is_now = of_item.and_then(|bills| bills.get(*place));
        *place += 1;
        let is_paid = is_now.is_some_and(|now| !now.paid_by.is_empty());
        if !one.paid_by.is_empty() && !is_paid {
            opened.push(one.clone());
        }
    }
    opened
}

fn item(read: &ReadItem) -> PlannedItemId {
    match read {
        ReadItem::Whole(bills) => bills.item.id,
        ReadItem::Failing { item, .. } => item.item,
    }
}

fn links(read: &ReadItem) -> &[coffer_store::BillPaymentRecord] {
    match read {
        ReadItem::Whole(bills) => &bills.records.payments,
        ReadItem::Failing { links, .. } => links,
    }
}
