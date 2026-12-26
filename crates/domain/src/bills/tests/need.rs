//! I5: while a bill is held, no answer that it was paid, was skipped, ended or isn't this
//! payment's raises what the household needs, and before any answer the need is at least that of
//! every reading in which one payment pays one bill.

use jiff::civil::date;
use proptest::prelude::Strategy;
use proptest::{collection, option, prop_assert, proptest};

use super::Home;
use super::properties::{home, matched, other_category};
use crate::bills::{
    Bill, BillAnswer, BillId, BillLent, BillLink, BillRefusal, BillSaid, Bills, BillsInput,
    LinkBasis, PaymentPart, Weight,
};
use crate::ids::{CategoryId, TransactionId};

/// An amount for each budget: that of everything else, and that of [`other_category`].
type InBudgets = [i64; 2];

fn budget_of(category: Option<CategoryId>) -> usize {
    usize::from(category == Some(other_category()))
}

fn plus(mut sums: InBudgets, more: InBudgets) -> InBudgets {
    for (sum, more) in sums.iter_mut().zip(more) {
        *sum += more;
    }
    sums
}

/// A household, two budgets over everything it spends, and what covers did.
#[derive(Debug, Clone)]
struct Need {
    input: BillsInput,
    /// With what the covers in `to_budget` gave them.
    budgets: InBudgets,
    /// The bills whose cover went to a budget, and to which. The others' went elsewhere.
    to_budget: Vec<(BillId, usize)>,
}

impl Need {
    fn bills(&self) -> Bills {
        Bills::new(&self.input)
    }

    fn total(&self) -> i64 {
        let bills = self.bills();
        let held: i64 = bills.iter().map(|bill| bill.held_minor).sum();
        // As the forecast's budgets have it: what was spent in each category, less what bills take.
        let mut spent = [0, 0];
        let payments = self.input.payments.iter();
        for payment in payments.filter(|one| one.posted_on <= self.input.day) {
            for part in payment.parts.iter().filter(|part| part.category.is_some()) {
                spent[budget_of(part.category)] += part.amount_minor;
            }
        }
        for one in bills.taken().payments() {
            spent[budget_of(Some(one.category))] -= one.amount.minor_units;
        }
        for one in bills.spending().iter().filter(|one| one.category.is_none()) {
            spent[budget_of(None)] += one.amount.minor_units;
        }
        held + self.left_after(spent)
    }

    fn left_after(&self, spent: InBudgets) -> i64 {
        let budgets = self.budgets.iter().zip(spent);
        budgets.map(|(budget, spent)| (budget - spent).max(0)).sum()
    }

    /// What of a payment is linked to nothing, by budget. What it paid comes out of the category
    /// of a bill it paid first. One linked whole leaves nothing, given back or not.
    fn rest_by_budget(&self, bills: &Bills, transaction: TransactionId) -> InBudgets {
        let mut payments = self.input.payments.iter();
        let payment = payments.find(|one| one.transaction == transaction).unwrap();
        if self.rest_of(bills, transaction) == 0 {
            return [0, 0];
        }
        let mut linked = payment.amount.minor_units - self.rest_of(bills, transaction);
        let paid_in = |category| {
            let mut paid = bills.iter().filter(|bill| {
                let mut links = bill.payments.iter();
                links.any(|link| link.transaction == transaction)
            });
            paid.any(|bill| bill.category == category)
        };
        let mut parts = payment.parts.clone();
        parts.sort_by_key(|part| (!paid_in(part.category), part.category));
        let mut rest = [0, 0];
        for part in parts {
            let taken = linked.min(part.amount_minor.max(0));
            linked -= taken;
            rest[budget_of(part.category)] += part.amount_minor - taken;
        }
        rest
    }

    fn lent(&self, bill: BillId) -> i64 {
        let of = self.input.lent.iter().filter(|one| one.bill == bill);
        of.map(|one| one.amount_minor).sum()
    }

    /// What of a payment is linked to nothing.
    fn rest_of(&self, bills: &Bills, transaction: TransactionId) -> i64 {
        let mut payments = self.input.payments.iter();
        let payment = payments.find(|one| one.transaction == transaction).unwrap();
        let links = bills.iter().flat_map(|bill| &bill.payments);
        let links = links.filter(|link| link.transaction == transaction);
        payment.amount.minor_units - links.map(|link| link.amount_minor).sum::<i64>()
    }

    fn close(&mut self, bill: BillId, said: BillSaid) {
        self.input.answers.retain(|one| one.bill != bill);
        self.input.answers.push(BillAnswer { bill, said });
    }

    /// The date is no longer one of its item's: its cover goes back.
    fn end(&mut self, bill: BillId) {
        let mut covers = self.to_budget.iter();
        if let Some(&(_, budget)) = covers.find(|(lent_by, _)| *lent_by == bill) {
            self.budgets[budget] -= self.lent(bill);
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

    /// A member links what is left of the payment.
    fn link(&mut self, transaction: TransactionId, bill: BillId) {
        let bills = self.bills();
        let amount_minor = self.rest_of(&bills, transaction);
        self.input.links.push(BillLink {
            closes: bills.get(bill).is_some_and(|bill| bill.is_approximate),
            transaction,
            bill,
            amount_minor,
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
        (0_usize..9, 0_i64..=12, option::weighted(0.6, 0_usize..2)),
        0..3,
    );
    let budgets = [0_i64..=40, 0_i64..=40];
    (home(), budgets, lent).prop_map(|(input, tens, lent)| {
        let mut need = Need {
            input: matched(input),
            budgets: tens.map(|tens| tens * 10),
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
                if let Some(budget) = to_budget {
                    need.budgets[budget] += amount_minor;
                    need.to_budget.push((bill.id, budget));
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
                by: Weight::Member,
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

fn is_shown(bill: &Bill, transaction: TransactionId) -> bool {
    let mut shown = bill.may_be_paid_by.shown.iter();
    shown.any(|one| one.transaction == transaction)
}

/// The seventh thing on the design's list. Groceries of 82 with 27 of clothes taken back paid 55 of a
/// bill of 60, whose other 5 are held, and neither budget has any of it. The date ends, so the payment
/// is spending: the clothes have the 27 back, which are 27 to spend.
#[test]
fn ending_a_date_can_give_a_budget_back_what_its_payment_gave_back() {
    let on = date(2026, 11, 1);
    let mut home = Home::on(date(2026, 11, 10));
    let bill = home.bill(60, &[on]);
    let paid = home.pay("SHOP", 55, on);
    let parts = &mut home.payment(paid).parts;
    parts[0].amount_minor = 82;
    parts.push(PaymentPart {
        category: Some(other_category()),
        amount_minor: -27,
    });
    home.link(paid, bill, on, 55);
    let mut need = Need {
        input: home.input,
        budgets: [0, 0],
        to_budget: Vec::new(),
    };
    assert_eq!(need.total(), 5);
    let before = need.bills();
    need.end(BillId { item: bill, on });
    assert_eq!(need.total(), 27);
    assert!(brings_something_new(&before, &need.bills()));
}

/// Whether the answer brought one of the new things that may raise the need, as the design lists
/// them (§8, I5).
fn brings_something_new(before: &Bills, after: &Bills) -> bool {
    // A split linked whole that gave money back is spending again, all of it or in part:
    // `ending_a_date_can_give_a_budget_back_what_its_payment_gave_back` has the amounts.
    let gave_back = |bills: &Bills| {
        let taken = bills.taken().payments().iter();
        let back = taken.filter(|one| one.amount.minor_units < 0);
        back.map(|one| one.transaction).collect::<Vec<_>>()
    };
    let still = gave_back(after);
    if gave_back(before).iter().any(|one| !still.contains(one)) {
        return true;
    }
    let was_linked = |transaction| {
        let mut links = before.iter().flat_map(|one| &one.payments);
        links.any(|link| link.transaction == transaction)
    };
    after.iter().any(|bill| {
        let was = before.get(bill.id).unwrap();
        // coffer then links the payment to a bill no longer held:
        // `refusing_a_payment_can_show_that_it_paid_an_older_bill` has the amounts.
        if !was.is_held && bill.paid_minor > was.paid_minor {
            return true;
        }
        // The payment of a date that ended is then in question for another bill.
        // `ending_a_date_can_put_its_payment_in_question` has the amounts.
        let mut shown = bill.may_be_paid_by.shown.iter();
        if shown.any(|one| was_linked(one.transaction) && !is_shown(was, one.transaction)) {
            return true;
        }
        // A part payment while another is in question for the bill, whether or not coffer then
        // links that one too: `a_part_payment_beside_another_in_question_can_raise_the_need`.
        // An approximate bill has no part payments.
        let is_known = |link: &BillLink| {
            let mut links = was.payments.iter();
            links.any(|old| old.transaction == link.transaction)
        };
        let mut links = bill.payments.iter();
        let is_part = !bill.is_approximate
            && links.any(|link| !is_known(link) && link.amount_minor < was.left_minor);
        let has_another =
            was.may_be_paid_by.shown.len() > 1 || !bill.may_be_paid_by.shown.is_empty();
        // Or an older date turns out missed and is held again.
        bill.is_held && !was.is_held || is_part && has_another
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
    // Every other payment is spending, whatever rule 7 counts of it.
    let certain = need.input.payments.iter();
    let certain = certain.filter(|one| one.posted_on <= need.input.day);
    let certain = certain.filter(|one| !open.contains(&one.transaction));
    let certain = certain.map(|one| need.rest_by_budget(&bills, one.transaction));
    let certain = certain.fold([0, 0], plus);
    let mut worst = 0;
    // Payments decided, what is held for each bill if one paid it, and what was spent.
    let mut stack = vec![(0, vec![None; held.len()], certain)];
    while let Some((at, paid, spent)) = stack.pop() {
        let Some(&transaction) = open.get(at) else {
            let still = held.iter().zip(&paid);
            let still: i64 = still
                .map(|(bill, paid)| paid.unwrap_or(bill.held_minor))
                .sum();
            worst = worst.max(still + need.left_after(spent));
            continue;
        };
        let amount = need.rest_of(&bills, transaction);
        let rest = need.rest_by_budget(&bills, transaction);
        stack.push((at + 1, paid.clone(), plus(spent, rest)));
        for (place, bill) in held.iter().enumerate() {
            if paid[place].is_none() && is_shown(bill, transaction) {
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

/// Films of 100 at a shop that sells other things, 60 of them lent to a budget that has 360 with
/// them. 70 and 30 paid there are in question: 40 are held, the 70 take 40 off the budget and the
/// 30 all of it, so 330 are needed. "The 70 paid the films" leaves 30 to pay, which the other
/// payment is to the cent. Neither is spending then, and 360 are needed.
#[test]
fn a_part_payment_beside_another_in_question_can_raise_the_need() {
    let on = date(2026, 11, 1);
    let mut home = Home::on(date(2026, 11, 10));
    let films = home.bill(100, &[on]);
    home.confirm(films, "shop", true);
    let part = home.pay("SHOP", 70, on);
    home.pay("SHOP", 30, on);
    let bill = BillId { item: films, on };
    home.input.lent.push(BillLent {
        bill,
        amount_minor: 60,
    });
    assert_eq!(home.matches(), 0);
    let mut need = Need {
        input: home.input,
        budgets: [360, 0],
        to_budget: vec![(bill, 0)],
    };
    assert_eq!(need.total(), 330);
    let before = need.bills();
    need.link(part, bill);
    need.input = matched(need.input);
    assert_eq!(need.total(), 360);
    assert!(brings_something_new(&before, &need.bills()));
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
