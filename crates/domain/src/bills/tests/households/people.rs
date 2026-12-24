//! A household lived day by day: payments post and are filed, coffer links them, and whoever is
//! there confirms names and answers.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::super::usd;
use super::check::{Check, Said, Tally, judged_from};
use super::life::{BILLERS, CATEGORIES, END, FIRST, FROM, Kind, LAST, Life, months_on, plus};
use crate::bills::{
    BillAnswer, BillId, BillItem, BillLink, BillName, BillPayment, BillRefusal, BillSaid,
    BillState, Bills, BillsInput, DueDate, LinkBasis, PaymentPart, PaymentWords, SAID_FROM_DAYS,
    match_payments,
};
use crate::ids::{CategoryId, PlannedItemId, TransactionId};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Who {
    /// Nobody confirms or answers anything.
    Nobody,
    /// A member confirms the names once and never answers.
    NamesOnly,
    /// A member confirms the names at once and answers within a week.
    Weekly,
}

/// How long a caution waits for an answer: the next look, a week later.
const WAITS_DAYS: i64 = 6;

/// A name as text: only letters, since a word with a digit is left out.
fn text(name: u32) -> String {
    let letter = |digit: u32| char::from_digit(digit + 10, 36).unwrap();
    ["biller", "shop"][usize::from(name < BILLERS)]
        .chars()
        .chain([
            letter(name / 100),
            letter(name / 10 % 10),
            letter(name % 10),
        ])
        .collect()
}

struct Home<'a> {
    life: &'a Life,
    categories: Vec<CategoryId>,
    items: Vec<PlannedItemId>,
    rows: Vec<TransactionId>,
    input: BillsInput,
}

pub(super) fn live(life: &Life, who: Who, tally: &mut Tally) {
    let mut home = Home::new(life);
    if who != Who::Nobody {
        home.confirm_names();
    }
    let looks = look_days();
    let mut check = Check::default();
    let mut since: BTreeMap<usize, Date> = BTreeMap::new();
    let mut asked = BTreeSet::new();
    let mut day = FROM;
    while day <= END {
        home.reach(day);
        if looks.contains(&day) && day >= plus(FIRST, -40) {
            for item in &mut home.input.items {
                item.owed_from = judged_from();
            }
            let bills = Bills::new(&home.input);
            let said = home.said(&bills);
            since.retain(|item, _| said.items.contains(item));
            for &item in &said.items {
                since.entry(item).or_insert(day);
            }
            check.look(life, said, day, tally);
            if who == Who::Weekly {
                for (&item, &from) in &since {
                    if plus(from, WAITS_DAYS) <= day && home.answer(item, &bills, &mut asked) {
                        tally.answers += u64::from(day >= FIRST && day < LAST);
                    }
                }
                home.matches();
            }
        }
        day = plus(day, 1);
    }
    check.end(life, tally);
    home.count_links(tally);
    tally.homes += 1;
}

/// Five looks a month.
fn look_days() -> BTreeSet<Date> {
    let starts = (0..).map(|ahead| months_on(FROM, ahead));
    let starts = starts.take_while(|start| *start <= END);
    starts
        .flat_map(|start| {
            let end = plus(months_on(start, 1), -1);
            [start, plus(start, 7), plus(start, 14), plus(start, 21), end]
        })
        .collect()
}

impl<'a> Home<'a> {
    fn new(life: &'a Life) -> Self {
        let categories: Vec<_> = (0..CATEGORIES).map(|_| CategoryId::new()).collect();
        let items: Vec<_> = life.items.iter().map(|_| PlannedItemId::new()).collect();
        let bills = life.items.iter().zip(&items).enumerate();
        let bills = bills.map(|(at, (one, &item))| BillItem {
            item,
            dates: life
                .owed
                .iter()
                .filter(|owed| owed.item == at)
                .map(|owed| DueDate {
                    on: owed.on,
                    amount: usd(one.amount),
                    category: Some(categories[one.category]),
                })
                .collect(),
            owed_from: FROM,
            names: Vec::new(),
            paid_outside_from: None,
            matching_failed: false,
        });
        Self {
            life,
            input: BillsInput {
                day: FROM,
                items: bills.collect(),
                payments: Vec::new(),
                links: Vec::new(),
                answers: Vec::new(),
                refusals: Vec::new(),
                lent: Vec::new(),
            },
            categories,
            items,
            rows: life.rows.iter().map(|_| TransactionId::new()).collect(),
        }
    }

    /// The names a member can tell: those of a biller's own.
    fn confirm_names(&mut self) {
        for (one, item) in self.life.items.iter().zip(&mut self.input.items) {
            let own = one.name.filter(|&name| name >= BILLERS);
            if let Some(name) = own.filter(|_| one.kind != Kind::Cash) {
                let sells_more = one.kind == Kind::Subscription;
                item.names
                    .push(BillName::new(&text(name), sells_more).unwrap());
            }
        }
    }

    /// What is posted and filed by `day`, matched.
    fn reach(&mut self, day: Date) {
        self.input.day = day;
        let mut is_new = false;
        for (at, row) in self.life.rows.iter().enumerate() {
            if row.posted > day {
                break;
            }
            let category = row.category(day).map(|at| self.categories[at]);
            if let Some(payment) = self.input.payments.get_mut(at) {
                is_new |= payment.parts[0].category != category;
                payment.parts[0].category = category;
                continue;
            }
            is_new = true;
            let name = row.name.map(text);
            self.input.payments.push(BillPayment {
                transaction: self.rows[at],
                posted_on: row.posted,
                amount: usd(row.amount),
                words: PaymentWords::new(name.as_deref(), Some("SEPA DIRECT DEBIT 0123")),
                parts: vec![PaymentPart {
                    category,
                    amount_minor: row.amount,
                }],
                may_be_duplicate: false,
            });
        }
        if is_new {
            self.matches();
        }
    }

    fn matches(&mut self) {
        let made = match_payments(&self.input);
        self.input.links.extend(made);
    }

    fn said(&self, bills: &Bills) -> Said {
        let mut said = Said::default();
        let place = |item: PlannedItemId| self.items.iter().position(|one| *one == item).unwrap();
        for bill in bills.iter() {
            let key = (place(bill.id.item), bill.id.on);
            if bill.state == BillState::Open {
                said.open.insert(key, (bill.left_minor, bill.is_held));
            } else if bill.id.on > self.input.day && bill.state == BillState::Paid {
                said.paid_early.insert(key);
            }
        }
        said.items = bills.unpaid().iter().map(|one| place(one.item)).collect();
        said
    }

    fn say(&mut self, bill: BillId, said: BillSaid) {
        self.input.answers.retain(|one| one.bill != bill);
        self.input.answers.push(BillAnswer { bill, said });
    }

    /// One answer for everything open of an item, unless there is nothing new to say of it.
    fn answer(&mut self, item: usize, bills: &Bills, asked: &mut BTreeSet<(usize, Date)>) -> bool {
        let (life, day) = (self.life, self.input.day);
        let id = self.items[item];
        let open: Vec<_> = bills
            .iter()
            .filter(|bill| bill.id.item == id && bill.state == BillState::Open)
            .collect();
        let latest = open.last().unwrap().id.on;
        let real = |on: Date| {
            let mut owed = life.owed.iter().enumerate();
            owed.find(|(_, one)| one.item == item && one.on == on)
                .unwrap()
        };
        let is_unsaid = |bill: &&&crate::bills::Bill| {
            !bill.is_said_owed && plus(bill.id.on, SAID_FROM_DAYS) <= day
        };
        let is_new = open.iter().any(|bill| is_unsaid(&bill)) && !asked.contains(&(item, latest));
        let is_settled = open.iter().any(|bill| {
            let (_, one) = real(bill.id.on);
            one.left(day) == 0 || one.parts.len() > 1
        });
        if !is_new && !is_settled {
            return false;
        }
        asked.insert((item, latest));
        if life.items[item].kind == Kind::Cash {
            self.input.items[item].paid_outside_from = Some(FROM);
            return true;
        }
        if let Some(ended) = life.items[item].cancelled.filter(|on| *on <= day) {
            self.input.items[item].dates.retain(|due| due.on < ended);
        }
        for bill in open {
            let (at, one) = real(bill.id.on);
            self.link_what_paid(at, bill.id);
            if one.left(day) > 0 {
                self.say(bill.id, BillSaid::StillOwed);
            } else {
                self.say(bill.id, BillSaid::PaidInFull);
            }
            self.refuse_near(item, one.amount);
        }
        true
    }

    /// The payments that really paid a bill, wherever coffer had put them.
    fn link_what_paid(&mut self, at: usize, bill: BillId) {
        for (row, &transaction) in self.life.rows.iter().zip(&self.rows) {
            if row.posted > self.input.day || row.pays != Some(at) {
                continue;
            }
            let links = &mut self.input.links;
            links.retain(|link| link.transaction != transaction);
            links.push(BillLink {
                transaction,
                bill,
                amount_minor: row.amount,
                basis: LinkBasis::Member,
            });
        }
    }

    /// Says of each payment near the amount that isn't the item's that it isn't.
    fn refuse_near(&mut self, item: usize, amount: i64) {
        let linked: BTreeSet<_> = self.input.links.iter().map(|one| one.transaction).collect();
        let known: BTreeSet<_> = self.input.refusals.iter().copied().collect();
        for (row, &transaction) in self.life.rows.iter().zip(&self.rows) {
            let refusal = BillRefusal {
                transaction,
                item: self.items[item],
            };
            let is_its = row.pays.is_some_and(|at| self.life.owed[at].item == item);
            if row.posted <= self.input.day
                && (row.amount - amount).abs() * 10 <= amount
                && !is_its
                && !linked.contains(&transaction)
                && !known.contains(&refusal)
            {
                self.input.refusals.push(refusal);
            }
        }
    }

    /// The links left at the end that say something untrue.
    fn count_links(&self, tally: &mut Tally) {
        for link in &self.input.links {
            if link.bill.on < FIRST || link.bill.on >= LAST {
                continue;
            }
            let row = self
                .rows
                .iter()
                .position(|one| *one == link.transaction)
                .unwrap();
            match self.life.rows[row].pays {
                None => tally.to_purchase += 1,
                Some(at) if self.items[self.life.owed[at].item] == link.bill.item => {}
                Some(_) => tally.to_other_bill += 1,
            }
        }
    }
}
