//! Which of coffer's own links stand once something they rest on changed (bill matching design §5):
//! each by its own payment, bill and names, and by what the bill's other payments pay of it now.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{
    BillId, BillLink, BillPayment, BillsInput, JudgedLink, LinkBasis, paid_minor, still_stands,
};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_store::{ItemBills, PaymentRow};

use super::{Household, input, whole};

/// What is there beside the links that are judged.
pub(super) struct Beside<'a> {
    /// The payments of all links, those judged with every text the bank wrote of them.
    pub(super) rows: &'a [PaymentRow],
    /// The links nothing is asked of.
    pub(super) kept: &'a [BillLink],
    /// The payments of those that can't be read. Nobody knows whether they still pay what their
    /// links say, so they do.
    pub(super) unread: &'a BTreeSet<TransactionId>,
}

impl Household {
    /// Parts `judged` into those that stand, by what their own payment, bill and names are now, with
    /// the name each rests on, and those that don't. No other link of `judged` has a say in it, and
    /// one that isn't judged only for how much of the bill it pays now. One somebody refused doesn't
    /// stand, nor one by amount whose payment counts towards a goal.
    ///
    /// A name can have thousands of links, and all wait for the write lock meanwhile, so nothing is
    /// searched for once for each of them.
    pub(super) fn those_that_stand(
        &self,
        judged: Vec<BillLink>,
        beside: &Beside<'_>,
    ) -> (Vec<JudgedLink>, Vec<BillLink>) {
        if judged.is_empty() {
            return (Vec::new(), judged);
        }
        let by_name = judged.iter().filter(|link| link.basis == LinkBasis::Name);
        let by_name: Vec<BillLink> = by_name.copied().collect();
        let of: BTreeSet<_> = judged.iter().map(|link| link.transaction).collect();
        let payments = input::payments(those(beside.rows, &of), &by_name).into_iter();
        let payments: BTreeMap<TransactionId, BillPayment> =
            payments.map(|one| (one.transaction(), one)).collect();
        let items: BTreeSet<PlannedItemId> = judged.iter().map(|link| link.bill.item).collect();
        let others = self.paid_by_others(&items, beside);
        let mut names = BTreeMap::new();
        let mut dates = BTreeMap::new();
        let mut refused = BTreeSet::new();
        let mut kept_amounts = BTreeSet::new();
        for bills in whole(&self.read).filter(|one| items.contains(&one.item.id)) {
            let (item, records) = (bills.item.id, &bills.records);
            names.insert(item, input::confirmed(&records.names));
            let of_item = self.dates[&item].iter();
            dates.extend(of_item.map(|due| (BillId { item, on: due.on() }, due)));
            kept_amounts.extend(records.amounts.iter().map(|one| one.bill));
            let of_item = records.refusals.iter();
            refused.extend(of_item.map(|one| (one.transaction, item)));
        }
        let stands = |link: &BillLink| {
            let (item, transaction) = (link.bill.item, link.transaction);
            let (names, payment) = (names.get(&item)?, payments.get(&transaction)?);
            if refused.contains(&(transaction, item)) {
                return None;
            }
            let due = dates.get(&link.bill).copied();
            let others = others.get(&link.bill).copied().unwrap_or(0);
            // Matched anew, the payment would be held against today's plan and not against what the
            // bill was paid at.
            let corrected = due.filter(|due| {
                let paid = payment.amount();
                let is_kept = kept_amounts.contains(&link.bill);
                let mut links = beside.kept.iter();
                link.basis == LinkBasis::Name
                    && is_kept
                    && paid.currency == due.amount().currency
                    && paid.minor_units >= due.amount().minor_units
                    && links.all(|one| one.transaction != transaction)
            });
            let link = BillLink {
                amount_minor: corrected.map_or(link.amount_minor, |_| payment.amount().minor_units),
                ..*link
            };
            still_stands(&link, payment, due, names, others)
        };
        let (mut stand, mut fall) = (Vec::new(), Vec::new());
        for link in judged {
            match stands(&link) {
                Some(judged) => stand.push(judged),
                None => fall.push(link),
            }
        }
        (stand, fall)
    }

    /// What the links nothing is asked of pay now of each bill of `items`. A payment may pay other
    /// items' bills too, and counts for no more than it is.
    fn paid_by_others(
        &self,
        items: &BTreeSet<PlannedItemId>,
        beside: &Beside<'_>,
    ) -> BTreeMap<BillId, i128> {
        let read = self.as_paid(items, beside.kept, beside.rows);
        let mut paid = paid_minor(&read);
        let unread = read.links.iter();
        for link in unread.filter(|link| beside.unread.contains(&link.transaction)) {
            *paid.entry(link.bill).or_default() += i128::from(link.amount_minor);
        }
        paid
    }

    /// The bills of `items`, with those of `links` that pay them, and all else that these payments
    /// pay. `rows` has the payments.
    pub(super) fn as_paid(
        &self,
        items: &BTreeSet<PlannedItemId>,
        links: &[BillLink],
        rows: &[PaymentRow],
    ) -> BillsInput {
        let of_these = links.iter();
        let of_these = of_these.filter(|link| items.contains(&link.bill.item));
        let paying: BTreeSet<_> = of_these.map(|link| link.transaction).collect();
        let links = links.iter();
        let links = links.filter(|link| paying.contains(&link.transaction));
        let links: Vec<BillLink> = links.copied().collect();

        let of: Vec<&ItemBills> = whole(&self.read).collect();
        let own = of.iter().filter(|bills| items.contains(&bills.item.id));
        // Paid is paid, whether or not the item was paused that month.
        let own = own.map(|bills| {
            let mut item = input::bill_item(bills, Vec::new());
            item.dates.clone_from(&self.dates[&bills.item.id]);
            item
        });
        let mut read = input::without_payments(self.day, own.collect(), &of);
        read.payments = input::payments(those(rows, &paying), &links);
        read.links = links;
        read
    }
}

fn those(rows: &[PaymentRow], these: &BTreeSet<TransactionId>) -> Vec<PaymentRow> {
    let rows = rows.iter().filter(|row| these.contains(&row.transaction));
    rows.cloned().collect()
}
