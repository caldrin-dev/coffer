//! The links of an item's bills and of the payments a request names, and what each payment pays of
//! each bill: read once, and kept as the request leaves them. A payment can have tens of thousands
//! of links and a bill thousands, so what is asked of them for each payment is looked up.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillId, Weight};
use coffer_domain::ids::{PlannedItemId, TransactionId};
use coffer_store::{BillPaymentRecord, LinkMadeBy, SaidBy};
use jiff::civil::Date;

/// Who made a link, unless coffer did.
pub(super) fn person(link: &BillPaymentRecord) -> Option<SaidBy> {
    match link.made_by {
        LinkMadeBy::Person(by) => Some(by),
        LinkMadeBy::Name | LinkMadeBy::Exact => None,
    }
}

/// What the links that count pay of one bill.
#[derive(Default)]
struct Paid {
    by_hand: BTreeMap<TransactionId, i64>,
    by_hand_minor: i128,
    coffers: BTreeMap<TransactionId, i64>,
    coffers_minor: i128,
    /// coffer's, the largest first.
    largest: BTreeSet<(Reverse<i64>, TransactionId)>,
}

impl Paid {
    fn add(&mut self, payment: TransactionId, pays: i64, weight: Weight) {
        self.remove(payment);
        if weight == Weight::Coffer {
            self.coffers.insert(payment, pays);
            self.coffers_minor += i128::from(pays);
            self.largest.insert((Reverse(pays), payment));
        } else {
            self.by_hand.insert(payment, pays);
            self.by_hand_minor += i128::from(pays);
        }
    }

    fn remove(&mut self, payment: TransactionId) {
        if let Some(pays) = self.by_hand.remove(&payment) {
            self.by_hand_minor -= i128::from(pays);
        }
        if let Some(pays) = self.coffers.remove(&payment) {
            self.coffers_minor -= i128::from(pays);
            self.largest.remove(&(Reverse(pays), payment));
        }
    }

    fn get(&self, payment: TransactionId) -> Option<i64> {
        let by_hand = self.by_hand.get(&payment);
        by_hand.or_else(|| self.coffers.get(&payment)).copied()
    }
}

#[derive(Default)]
pub(super) struct Links {
    of_payment: BTreeMap<TransactionId, BTreeMap<BillId, BillPaymentRecord>>,
    of_bill: BTreeMap<BillId, BTreeSet<TransactionId>>,
    /// How much of each payment is linked by hand, whether or not it counts.
    by_hand: BTreeMap<TransactionId, i64>,
    /// The bills coffer linked each payment to by itself.
    coffers: BTreeMap<TransactionId, BTreeSet<BillId>>,
    /// Of the item's own bills.
    paid: BTreeMap<BillId, Paid>,
}

impl Links {
    /// Has `link` in the place of the one its payment has with its bill. It `pays` that much of the
    /// bill, or counts for nothing.
    pub(super) fn put(&mut self, link: BillPaymentRecord, pays: Option<i64>) {
        let (payment, bill) = (link.transaction, link.bill);
        self.remove(payment, bill);
        if person(&link).is_some() {
            *self.by_hand.entry(payment).or_default() += link.amount_minor;
        } else {
            self.coffers.entry(payment).or_default().insert(bill);
        }
        if let Some(pays) = pays {
            let weight = link.made_by.basis().weight();
            self.paid
                .entry(bill)
                .or_default()
                .add(payment, pays, weight);
        }
        self.of_payment
            .entry(payment)
            .or_default()
            .insert(bill, link);
        self.of_bill.entry(bill).or_default().insert(payment);
    }

    pub(super) fn remove(&mut self, payment: TransactionId, bill: BillId) {
        let of = self.of_payment.get_mut(&payment);
        let Some(link) = of.and_then(|of| of.remove(&bill)) else {
            return;
        };
        if person(&link).is_some() {
            *self.by_hand.entry(payment).or_default() -= link.amount_minor;
        }
        if let Some(of) = self.coffers.get_mut(&payment) {
            of.remove(&bill);
        }
        if let Some(of) = self.of_bill.get_mut(&bill) {
            of.remove(&payment);
        }
        if let Some(paid) = self.paid.get_mut(&bill) {
            paid.remove(payment);
        }
    }

    /// `payment` was refused for `item`: coffer's own links of the two count no more, and go as the
    /// payments are matched.
    pub(super) fn refuse(&mut self, payment: TransactionId, item: PlannedItemId) {
        for link in self.with_item(payment, item) {
            if person(&link).is_none()
                && let Some(paid) = self.paid.get_mut(&link.bill)
            {
                paid.remove(payment);
            }
        }
    }

    pub(super) fn get(&self, payment: TransactionId, bill: BillId) -> Option<BillPaymentRecord> {
        self.of_payment.get(&payment)?.get(&bill).copied()
    }

    /// What `payment` pays of `bill`, unless it counts for nothing there.
    pub(super) fn pays(&self, payment: TransactionId, bill: BillId) -> Option<i64> {
        self.paid.get(&bill)?.get(payment)
    }

    /// How much of `payment` is linked by hand.
    pub(super) fn by_hand(&self, payment: TransactionId) -> i64 {
        self.by_hand.get(&payment).copied().unwrap_or(0)
    }

    /// The bills to which coffer linked `payment` by itself.
    pub(super) fn coffers(&self, payment: TransactionId) -> Vec<BillPaymentRecord> {
        let bills = self.coffers.get(&payment).into_iter().flatten();
        bills.filter_map(|bill| self.get(payment, *bill)).collect()
    }

    /// Those made by hand of `payment` with other bills than `bill`.
    pub(super) fn by_hand_beside(
        &self,
        payment: TransactionId,
        bill: BillId,
    ) -> impl Iterator<Item = (&BillPaymentRecord, SaidBy)> {
        let of = self.of_payment.get(&payment).into_iter().flatten();
        let others = of.filter(move |(other, _)| **other != bill);
        others.filter_map(|(_, link)| Some((link, person(link)?)))
    }

    /// All of `bill`, whether or not they count.
    pub(super) fn of_bill(&self, bill: BillId) -> Vec<BillPaymentRecord> {
        let payments = self.of_bill.get(&bill).into_iter().flatten();
        let links = payments.filter_map(|payment| self.get(*payment, bill));
        links.collect()
    }

    /// Those that count for `bill`.
    pub(super) fn paying(&self, bill: BillId) -> Vec<BillPaymentRecord> {
        let mut links = self.paying_by_hand(bill);
        let coffers = self.paid.get(&bill).into_iter();
        let coffers = coffers.flat_map(|paid| paid.coffers.keys());
        links.extend(coffers.filter_map(|payment| self.get(*payment, bill)));
        links
    }

    /// Those made by hand that count for `bill`.
    pub(super) fn paying_by_hand(&self, bill: BillId) -> Vec<BillPaymentRecord> {
        let by_hand = self.paid.get(&bill).into_iter();
        let by_hand = by_hand.flat_map(|paid| paid.by_hand.keys());
        let links = by_hand.filter_map(|payment| self.get(*payment, bill));
        links.collect()
    }

    /// What links by hand of other payments than `payment` pay of `bill`, if there are any.
    pub(super) fn paid_by_hand_beside(&self, payment: TransactionId, bill: BillId) -> Option<i128> {
        let paid = self.paid.get(&bill)?;
        let own = paid.by_hand.get(&payment);
        let others = paid.by_hand.len() - usize::from(own.is_some());
        let own = own.copied().map_or(0, i128::from);
        (others > 0).then_some(paid.by_hand_minor - own)
    }

    /// What links of other payments than `payment` pay of `bill`.
    pub(super) fn paid_beside(&self, payment: TransactionId, bill: BillId) -> i128 {
        self.paid.get(&bill).map_or(0, |paid| {
            let own = paid.get(payment).map_or(0, i128::from);
            paid.by_hand_minor + paid.coffers_minor - own
        })
    }

    /// Those of coffer's own on `bill`, but for that of `payment`, that give way so that the others
    /// pay what is left of it, `room`. The largest stay while they fit. If those that fit don't pay
    /// all of it, only those go, the smaller ones first, without which the others still do: what
    /// stays then counts for no more than is needed.
    pub(super) fn giving_way(
        &self,
        payment: TransactionId,
        bill: BillId,
        room: i128,
    ) -> Vec<BillPaymentRecord> {
        let Some(paid) = self.paid.get(&bill) else {
            return Vec::new();
        };
        let own = paid.coffers.get(&payment).copied().map_or(0, i128::from);
        if paid.coffers_minor - own <= room {
            return Vec::new();
        }
        let others = || paid.largest.iter().filter(|(_, one)| *one != payment);
        let mut left = room;
        let gone = others().filter(|(Reverse(pays), _)| {
            let fits = i128::from(*pays) <= left;
            if fits {
                left -= i128::from(*pays);
            }
            !fits
        });
        let gone: Vec<TransactionId> = gone.map(|(_, one)| *one).collect();
        let link = |one| self.get(one, bill);
        if left <= 0 {
            return gone.into_iter().filter_map(link).collect();
        }
        // One may count for less than its payment could pay, beside what was linked by hand before.
        let could = |one: BillPaymentRecord| {
            let of_others = self.by_hand(one.transaction);
            (i128::from(one.amount_minor) - i128::from(of_others), one)
        };
        let all = others().filter_map(|(_, one)| link(*one));
        let mut all: Vec<(i128, BillPaymentRecord)> = all.map(could).collect();
        all.sort_by_key(|(could, one)| (*could, one.transaction));
        let mut over = all.iter().map(|(could, _)| could).sum::<i128>() - room;
        all.retain(|(could, _)| {
            let goes = *could <= over;
            if goes {
                over -= could;
            }
            goes
        });
        all.into_iter().map(|(_, one)| one).collect()
    }

    /// Those of `payment` with bills of `item`.
    pub(super) fn with_item(
        &self,
        payment: TransactionId,
        item: PlannedItemId,
    ) -> Vec<BillPaymentRecord> {
        let day = |on| BillId { item, on };
        let of = self.of_payment.get(&payment);
        let of = of.map(|of| of.range(day(Date::MIN)..=day(Date::MAX)));
        of.into_iter().flatten().map(|(_, link)| *link).collect()
    }
}
