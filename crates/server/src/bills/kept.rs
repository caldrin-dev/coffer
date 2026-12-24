//! What a change of plan leaves of the bills already paid (bill matching design §5, §7): each keeps
//! its links and the amount it was paid at.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::audit::AuditChanges;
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
    /// Storage failures, including an unknown item and one with a row that no longer parses, which
    /// is logged with its item: nobody could say then what its bills were paid at.
    pub(crate) async fn read(
        tx: &mut StoreTx,
        item: PlannedItemId,
        day: Date,
        month: CalendarMonth,
    ) -> Result<Self, StoreError> {
        let read = Self::read_all(tx, item, day, month).await;
        if let Err(error) = &read {
            tracing::error!(%item, ?error, "an item can't be changed: its bills can't be read");
        }
        read
    }

    async fn read_all(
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
        let payments = tx
            .payments_for_bills(BillPaymentScope::These(&linked))
            .await?;
        let mut read = input::bill_item(&bills, Vec::new());
        // A paused item's bills were paid all the same.
        read.dates = input::at_kept_amounts(&bills, dates.clone());
        // Nobody knows whether a payment that can't be read still pays its bill, so it does.
        let unread = bills.records.payments.iter();
        let unread = unread.filter(|one| {
            let unreadable = &payments.unreadable;
            unreadable.contains(&one.transaction.to_string())
        });
        let unread: BTreeSet<Date> = unread.map(|one| one.bill.on).collect();
        let unread = read.dates.iter().filter(|due| unread.contains(&due.on()));
        let unread: Vec<_> = unread.map(|due| (due.on(), (due.amount(), true))).collect();
        let mut all = input::without_payments(day, vec![read], &[&bills]);
        all.payments = input::payments(payments.rows, &links);
        all.links = links;
        let read = Bills::new(&all);
        let paid = read.iter().filter(|bill| bill.state == BillState::Paid);
        let paid = paid.map(|bill| (bill.id.on, (bill.amount, !bill.payments.is_empty())));
        let paid = paid.chain(unread).collect();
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
    /// people said of a date stays on it. Records in `changes` the links that moved.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(crate) async fn keep(
        self,
        tx: &mut StoreTx,
        changes: AuditChanges,
    ) -> Result<AuditChanges, StoreError> {
        let item = self.bills.item.id;
        let now = tx.item_bills(item, self.month).await?;
        let dates = input::planned_dates(&now, input::last_day(&now, self.day));
        let moved = self.moved(&now, &dates);
        let went = self.move_links(tx, &moved).await?;

        let before: BTreeMap<Date, &DueDate> =
            self.dates.iter().map(|due| (due.on(), due)).collect();
        let planned: BTreeMap<Date, &DueDate> = dates.iter().map(|due| (due.on(), due)).collect();
        self.keep_amounts(tx, &moved, &planned).await?;

        let taken: BTreeSet<Date> = moved.values().copied().collect();
        for one in &self.bills.records.payments {
            let link = one.link();
            let on = link.bill.on;
            if link.basis.weight() != Weight::Coffer {
                continue;
            }
            let to = went.get(&(link.transaction, on)).copied().unwrap_or(on);
            // It has no other day to go to, and another bill moved to its own.
            let is_displaced = to == on && taken.contains(&on);
            let says = |due: &&DueDate| (due.amount(), due.category(), due.is_approximate());
            let differs = before.get(&on).map(says) != planned.get(&to).map(says);
            if is_displaced || differs && !self.paid.contains_key(&on) {
                let bill = BillId { item, on: to };
                tx.judge_link_again(&BillLink { bill, ..link }, true)
                    .await?;
            }
        }
        if went.is_empty() {
            return Ok(changes);
        }
        let from = went.keys().map(|(payment, on)| format!("{payment} {on}"));
        let to = went
            .iter()
            .map(|((payment, _), on)| format!("{payment} {on}"));
        let [from, to] = [from.collect::<Vec<_>>(), to.collect()].map(|all| all.join(","));
        Ok(changes.change("bill_links", from, to))
    }

    /// Keeps the amount of each paid bill that the plan now says another of. An amount kept before
    /// goes where its bill went, so that no other bill is read at it.
    async fn keep_amounts(
        &self,
        tx: &mut StoreTx,
        moved: &BTreeMap<Date, Date>,
        planned: &BTreeMap<Date, &DueDate>,
    ) -> Result<(), StoreError> {
        let item = self.bills.item.id;
        // Somebody's word stays on its date, and so does what it closed.
        let goes_to = |on: Date| {
            let is_words = matches!(self.paid.get(&on), Some((_, false)));
            let to = moved.get(&on).copied().filter(|_| !is_words);
            to.unwrap_or(on)
        };
        let before = self.bills.records.amounts.iter();
        let before: BTreeMap<Date, Money> = before.map(|one| (one.bill.on, one.amount)).collect();
        // Those that stay come first, and one that moves to the same day stands above them.
        let (stay, go): (Vec<_>, Vec<_>) = before
            .iter()
            .map(|(on, amount)| (goes_to(*on), *on, *amount))
            .partition(|(to, on, _)| to == on);
        let kept = stay.into_iter().chain(go);
        let mut after: BTreeMap<Date, Money> = kept.map(|(to, _, amount)| (to, amount)).collect();
        let taken: BTreeSet<Date> = moved.values().copied().collect();
        for (&on, &(amount, by_payment)) in &self.paid {
            let to = goes_to(on);
            if by_payment && to == on && taken.contains(&on) {
                // Another bill has its day now, and it has none.
                continue;
            }
            // One whose date is gone may come back, and was paid at this all the same.
            if planned.get(&to).is_none_or(|due| due.amount() != amount) {
                after.insert(to, amount);
            }
        }
        for on in before.keys().filter(|on| !after.contains_key(on)) {
            tx.delete_bill_amount(BillId { item, on: *on }).await?;
        }
        for (on, amount) in after {
            if before.get(&on) != Some(&amount) {
                let bill = BillId { item, on };
                tx.put_bill_amount(&BillAmountRecord { bill, amount })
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

    /// Moves each link with its bill, and answers where each that moved went, by its payment and
    /// the day it was on. Days keep their order, so once the links that go first are gone each
    /// finds its day free, unless a link of the same payment stays there: then it stays too.
    async fn move_links(
        &self,
        tx: &mut StoreTx,
        moved: &BTreeMap<Date, Date>,
    ) -> Result<BTreeMap<(TransactionId, Date), Date>, StoreError> {
        let links = &self.bills.records.payments;
        let taken = links.iter().map(|one| (one.transaction, one.bill.on));
        let mut taken: BTreeSet<(TransactionId, Date)> = taken.collect();
        let waiting = links
            .iter()
            .filter_map(|one| Some((one.transaction, one.bill, *moved.get(&one.bill.on)?)));
        let mut waiting: Vec<_> = waiting.collect();
        let mut went = BTreeMap::new();
        loop {
            let mut left = Vec::new();
            for &(payment, bill, to) in &waiting {
                if taken.contains(&(payment, to)) {
                    left.push((payment, bill, to));
                    continue;
                }
                tx.move_bill_payment(payment, bill, to).await?;
                taken.remove(&(payment, bill.on));
                taken.insert((payment, to));
                went.insert((payment, bill.on), to);
            }
            if left.len() == waiting.len() {
                return Ok(went);
            }
            waiting = left;
        }
    }
}
