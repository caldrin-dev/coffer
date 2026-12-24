//! What a change of plan leaves of the bills already paid (bill matching design §5, §7): each keeps
//! its links and the amount it was paid at.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillId, BillLink, BillState, Bills, DueDate, Weight};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_domain::money::Money;
use coffer_domain::plan::{CalendarMonth, PlanItemType};
use coffer_store::{
    BillAmountRecord, BillPaymentRecord, BillPaymentScope, ItemBills, StoreError, StoreTx,
};
use jiff::civil::Date;

use super::input;

/// The bills of one item before its plan changes, read in the transaction that changes it.
pub(crate) struct PlanBefore {
    day: Date,
    month: CalendarMonth,
    bills: ItemBills,
    /// As the plan says them, paused or not.
    dates: Vec<DueDate>,
    /// What each paid bill was paid at, and whether a payment that counts pays it.
    paid: BTreeMap<Date, (Money, bool)>,
}

impl PlanBefore {
    /// # Errors
    ///
    /// Storage failures, including an unknown item.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        item: PlannedItemId,
        day: Date,
        month: CalendarMonth,
    ) -> Result<Self, StoreError> {
        let bills = tx.item_bills(item, month).await?;
        let dates = input::planned_dates(&bills, input::last_day(&bills, day));
        let linked = bills.records.payments.iter().map(|one| one.transaction);
        let linked: BTreeSet<TransactionId> = linked.collect();
        let linked: Vec<TransactionId> = linked.into_iter().collect();
        // A payment may pay other items' bills too, and counts for no more than it is.
        let links = tx.bill_payments_of(&linked).await?;
        let links: Vec<BillLink> = links.iter().map(BillPaymentRecord::link).collect();
        let rows = tx
            .payments_for_bills(BillPaymentScope::These(&linked), None)
            .await?;
        let mut read = input::bill_item(&bills, Vec::new());
        // A paused item's bills were paid all the same.
        read.dates = input::at_kept_amounts(&bills, dates.clone());
        let mut all = input::without_payments(day, vec![read], &[&bills]);
        all.payments = input::payments(rows, &links);
        all.links = links;
        let read = Bills::new(&all);
        let paid = read.iter().filter(|bill| bill.state == BillState::Paid);
        let paid = paid.map(|bill| (bill.id.on, (bill.amount, !bill.payments.is_empty())));
        let paid = paid.collect();
        Ok(Self {
            day,
            month,
            bills,
            dates,
            paid,
        })
    }

    /// Once the plan has changed: moves the links whose dates moved, by their order in the month,
    /// keeps the amount of each paid bill, and has coffer's links to the others judged again. What
    /// people said of a date stays on it.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn keep(self, tx: &mut StoreTx) -> Result<(), StoreError> {
        let item = self.bills.item.id;
        let now = tx.item_bills(item, self.month).await?;
        let dates = input::planned_dates(&now, input::last_day(&now, self.day));
        let moved = self.moved(&now, &dates);
        self.move_links(tx, &moved).await?;

        let planned: BTreeMap<Date, &DueDate> = dates.iter().map(|due| (due.on(), due)).collect();
        let kept = self.bills.records.amounts.iter().map(|one| one.bill.on);
        let kept: BTreeSet<Date> = kept.collect();
        for (&on, &(amount, by_payment)) in &self.paid {
            // Somebody's word stays on its date, and so does what it closed.
            let to = if by_payment {
                moved.get(&on).copied().unwrap_or(on)
            } else {
                on
            };
            let differs = planned.get(&to).is_some_and(|due| due.amount() != amount);
            if differs || (to != on && kept.contains(&on)) {
                let bill = BillId { item, on: to };
                tx.put_bill_amount(&BillAmountRecord { bill, amount })
                    .await?;
            }
        }
        let before: BTreeMap<Date, &DueDate> =
            self.dates.iter().map(|due| (due.on(), due)).collect();
        for one in &self.bills.records.payments {
            let link = one.link();
            let on = link.bill.on;
            if link.basis.weight() != Weight::Coffer || self.paid.contains_key(&on) {
                continue;
            }
            let to = moved.get(&on).copied().unwrap_or(on);
            let says = |due: &&DueDate| (due.amount(), due.category(), due.is_approximate());
            if before.get(&on).map(says) != planned.get(&to).map(says) {
                let bill = BillId { item, on: to };
                tx.judge_link_again(&BillLink { bill, ..link }, true)
                    .await?;
            }
        }
        Ok(())
    }

    /// Where each date with a link went: the first of a month to its first, and a one-off's only
    /// one to the other. One that stayed, or has no date left, isn't there.
    fn moved(&self, now: &ItemBills, dates: &[DueDate]) -> BTreeMap<Date, Date> {
        if now.item.schedule.item_type() == PlanItemType::OneOff {
            let (Some(from), Some(to)) = (self.dates.first(), dates.first()) else {
                return BTreeMap::new();
            };
            let (from, to) = (from.on(), to.on());
            return (from != to).then_some((from, to)).into_iter().collect();
        }
        let after = input::by_month(dates);
        let mut moved = BTreeMap::new();
        for (month, before) in input::by_month(&self.dates) {
            let Some(after) = after.get(&month) else {
                continue;
            };
            let pairs = before.into_iter().zip(after.iter().copied());
            moved.extend(pairs.filter(|(from, to)| from != to));
        }
        moved
    }

    async fn move_links(
        &self,
        tx: &mut StoreTx,
        moved: &BTreeMap<Date, Date>,
    ) -> Result<(), StoreError> {
        let links = &self.bills.records.payments;
        let stays = |one: &BillPaymentRecord, on: Date| {
            let mut others = links
                .iter()
                .filter(|other| other.transaction == one.transaction);
            others.any(|other| other.bill.on == on && !moved.contains_key(&on))
        };
        let moving: Vec<(&BillPaymentRecord, Date)> = links
            .iter()
            .filter_map(|one| Some((one, *moved.get(&one.bill.on)?)))
            // Of two links of one payment none takes the other's place.
            .filter(|(one, to)| !stays(one, *to))
            .collect();
        // All leave before any arrives: one may go where another was.
        for (one, _) in &moving {
            tx.delete_bill_payment(one.transaction, one.bill).await?;
        }
        for (one, to) in moving {
            let bill = BillId { on: to, ..one.bill };
            tx.put_bill_payment(&BillPaymentRecord { bill, ..*one })
                .await?;
        }
        Ok(())
    }
}
