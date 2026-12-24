//! I5: while a bill is held, no answer that it was paid, was skipped, ended or isn't this
//! payment's raises what the household needs, and before any answer the need is at least that of
//! every reading in which one payment pays one bill.

use proptest::prelude::Strategy;
use proptest::{collection, prop_assert, proptest};

use super::properties::{home, matched};
use crate::bills::{
    Bill, BillAnswer, BillId, BillLent, BillLink, BillRefusal, BillSaid, BillState, Bills,
    BillsInput, LinkBasis,
};
use crate::ids::TransactionId;

/// A household, one budget over everything it spends, and what covers did.
#[derive(Debug, Clone)]
struct Need {
    input: BillsInput,
    /// With what the covers in `to_budget` gave it.
    budget: i64,
    /// The bills whose cover went to the budget. The others' went elsewhere.
    to_budget: Vec<BillId>,
}

impl Need {
    fn bills(&self) -> Bills {
        Bills::new(&self.input)
    }

    fn total(&self) -> i64 {
        let bills = self.bills();
        let held: i64 = bills.iter().map(|bill| bill.held_minor).sum();
        let spent: i64 = bills
            .spending()
            .iter()
            .map(|one| one.amount.minor_units)
            .sum();
        held + (self.budget - spent).max(0)
    }

    fn lent(&self, bill: BillId) -> i64 {
        let of = self.input.lent.iter().filter(|one| one.bill == bill);
        of.map(|one| one.amount_minor).sum()
    }

    fn amount_of(&self, transaction: TransactionId) -> i64 {
        let mut payments = self.input.payments.iter();
        let payment = payments.find(|one| one.transaction == transaction).unwrap();
        payment.amount.minor_units
    }

    fn close(&mut self, bill: BillId, said: BillSaid) {
        self.input.answers.retain(|one| one.bill != bill);
        self.input.answers.push(BillAnswer { bill, said });
    }

    /// The date is no longer one of its item's: its cover goes back.
    fn end(&mut self, bill: BillId) {
        if self.to_budget.contains(&bill) {
            self.budget -= self.lent(bill);
        }
        self.input.lent.retain(|one| one.bill != bill);
        self.input.links.retain(|one| one.bill != bill);
        for item in self
            .input
            .items
            .iter_mut()
            .filter(|one| one.item == bill.item)
        {
            item.dates.retain(|due| due.on != bill.on);
        }
    }

    fn link(&mut self, transaction: TransactionId, bill: BillId) {
        self.input.links.push(BillLink {
            transaction,
            bill,
            amount_minor: self.amount_of(transaction),
            basis: LinkBasis::Member,
        });
    }
}

/// The held bills, each with the payments that may be its own.
fn held(bills: &Bills) -> Vec<&Bill> {
    bills.iter().filter(|bill| bill.is_held).collect()
}

/// The pairs that are asked about: a payment and a held bill it may be.
fn asked(bills: &Bills) -> Vec<(TransactionId, BillId)> {
    let pairs = held(bills).into_iter().flat_map(|bill| {
        let shown = bill.may_be_paid_by.shown.iter();
        shown.map(|one| (one.transaction, bill.id))
    });
    pairs.collect()
}

fn needs() -> impl Strategy<Value = Need> {
    let lent = collection::vec(
        (0_usize..9, 0_i64..=12, proptest::bool::weighted(0.6)),
        0..3,
    );
    (home(), 0_i64..=40, lent).prop_map(|(input, tens, lent)| {
        let mut need = Need {
            input: matched(input),
            budget: tens * 10,
            to_budget: Vec::new(),
        };
        for (place, most, to_budget) in lent {
            let bills = need.bills();
            let Some(bill) = bills.iter().filter(|bill| bill.is_held).nth(place) else {
                continue;
            };
            // Never more than the date still holds.
            let amount_minor = bill.held_minor.min(most * 10);
            if amount_minor > 0 && need.lent(bill.id) == 0 {
                need.input.lent.push(BillLent {
                    bill: bill.id,
                    amount_minor,
                });
                if to_budget {
                    need.budget += amount_minor;
                    need.to_budget.push(bill.id);
                }
            }
        }
        need
    })
}

/// Answers one question about a held bill, chosen by the two numbers. `None` with nothing to ask.
fn answer(need: &Need, kind: usize, place: usize) -> Option<Need> {
    let bills = need.bills();
    let mut next = need.clone();
    let asked = asked(&bills);
    if kind < 3 || asked.is_empty() {
        let held = held(&bills);
        let bill = held.get(place % held.len().max(1))?.id;
        match kind % 3 {
            0 => next.close(bill, BillSaid::PaidAnotherWay),
            1 => next.close(bill, BillSaid::Skipped),
            _ => next.end(bill),
        }
    } else {
        let (transaction, bill) = asked[place % asked.len()];
        match kind {
            3 => next.input.refusals.push(BillRefusal {
                transaction,
                item: bill.item,
            }),
            4 => {
                next.link(transaction, bill);
                next.close(bill, BillSaid::PaidInFull);
            }
            _ => next.link(transaction, bill),
        }
    }
    next.input = matched(next.input);
    Some(next)
}

/// Whether the answer brought one of the new things that may raise the need: an older date turns
/// out missed and is held again, or a bill paid in part has another payment in question. Or, which
/// the design doesn't list, coffer then links the payment to a bill no longer held:
/// `refusing_a_payment_can_show_that_it_paid_an_older_bill` has the amounts.
fn brings_something_new(before: &Bills, after: &Bills) -> bool {
    after.iter().any(|bill| {
        let was = before.get(bill.id).unwrap();
        if !was.is_held && bill.paid_minor > was.paid_minor {
            return true;
        }
        // Nor this one: the payment of a date that ended is in question for another.
        // `ending_a_date_can_put_its_payment_in_question` has the amounts.
        let mut linked = before.iter().flat_map(|one| &one.payments);
        let mut shown = bill.may_be_paid_by.shown.iter();
        if linked.any(|link| shown.any(|one| one.transaction == link.transaction)) {
            return true;
        }
        let is_part = bill.state != BillState::Paid
            && bill.paid_minor > was.paid_minor
            && !bill.may_be_paid_by.shown.is_empty();
        bill.is_held && !was.is_held || is_part
    })
}

/// The most needed by any reading in which each payment asked about pays one held bill, in full
/// or in part, or none. Worked out from amounts alone.
fn worst_reading(need: &Need) -> i64 {
    let bills = need.bills();
    let held = held(&bills);
    let mut open: Vec<TransactionId> = asked(&bills).into_iter().map(|one| one.0).collect();
    open.sort();
    open.dedup();
    let certain = bills.spending().iter();
    let certain = certain.filter(|one| !open.contains(&one.transaction));
    let certain: i64 = certain.map(|one| one.amount.minor_units).sum();
    let mut worst = 0;
    // Payments decided, what is held for each bill if one paid it, and what was spent.
    let mut stack = vec![(0, vec![None; held.len()], certain)];
    while let Some((at, paid, spent)) = stack.pop() {
        let Some(&transaction) = open.get(at) else {
            let still = held.iter().zip(&paid);
            let still: i64 = still
                .map(|(bill, paid)| paid.unwrap_or(bill.held_minor))
                .sum();
            worst = worst.max(still + (need.budget - spent).max(0));
            continue;
        };
        let amount = need.amount_of(transaction);
        stack.push((at + 1, paid.clone(), spent + amount));
        for (place, bill) in held.iter().enumerate() {
            let mut shown = bill.may_be_paid_by.shown.iter();
            if paid[place].is_none() && shown.any(|one| one.transaction == transaction) {
                for left in [0, (bill.held_minor - amount).max(0)] {
                    let mut next = paid.clone();
                    next[place] = Some(left);
                    stack.push((at + 1, next, spent));
                }
            }
        }
    }
    worst
}

proptest! {
    #[test]
    fn the_need_is_at_least_that_of_every_reading(need in needs()) {
        prop_assert!(need.total() >= worst_reading(&need));
    }

    #[test]
    fn no_answer_raises_the_need(
        need in needs(),
        answers in collection::vec((0_usize..6, 0_usize..12), 1..6),
    ) {
        let mut now = need;
        for (kind, place) in answers {
            let Some(next) = answer(&now, kind, place) else { break };
            let is_new = brings_something_new(&now.bills(), &next.bills());
            prop_assert!(is_new || next.total() <= now.total(), "answer {kind}: {now:?} -> {next:?}");
            now = next;
        }
    }
}
