//! What coffer says against what is really owed.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;

use super::life::{CATEGORIES, FIRST, Kind, LAST, Life, plus};

/// How many bills of a sort were owed on some day looked at, and how many of them were silent.
#[derive(Default, Clone, Copy)]
pub(super) struct Silent {
    pub owed: u64,
    pub silent: u64,
}

impl Silent {
    fn add(&mut self, other: Self) {
        self.owed += other.owed;
        self.silent += other.silent;
    }

    fn count(&mut self, is_silent: bool) {
        self.owed += 1;
        self.silent += u64::from(is_silent);
    }

    pub fn silent_permille(self) -> u64 {
        self.silent * 1_000 / self.owed.max(1)
    }
}

/// What a run of households comes to.
#[derive(Default)]
pub(super) struct Tally {
    pub homes: u64,
    /// Bills that were never paid.
    pub never: Silent,
    /// Bills paid late, while unpaid.
    pub late: Silent,
    /// Bills of which the rest never came.
    pub short: Silent,
    pub to_purchase: u64,
    pub to_other_bill: u64,
    pub days: u64,
    pub needless: u64,
    pub answers: u64,
    pub over: i64,
    pub under: i64,
}

impl Tally {
    pub fn add(&mut self, other: &Self) {
        self.homes += other.homes;
        self.never.add(other.never);
        self.late.add(other.late);
        self.short.add(other.short);
        self.to_purchase += other.to_purchase;
        self.to_other_bill += other.to_other_bill;
        self.days += other.days;
        self.needless += other.needless;
        self.answers += other.answers;
        self.over += other.over;
        self.under += other.under;
    }

    /// The columns of the design's table: hundredths per household and year, permille, and for
    /// what is held, whole amounts a day.
    pub fn report(&self) -> String {
        let per = |count: u64| count * 100 / self.homes;
        let a_day = |sum: i64| sum / i64::try_from(self.days).unwrap() / 100;
        format!(
            "never {} of {} ({} permille), late {} of {}, short {} of {}, purchase {}, other bill {}, needless {} permille, answers {}, over {}, under {}",
            per(self.never.silent),
            per(self.never.owed),
            self.never.silent_permille(),
            per(self.late.silent),
            per(self.late.owed),
            per(self.short.silent),
            per(self.short.owed),
            per(self.to_purchase),
            per(self.to_other_bill),
            self.needless * 1_000 / self.days,
            per(self.answers),
            a_day(self.over),
            a_day(self.under),
        )
    }
}

/// Bills before this day are history, as at an upgrade two months before the year.
pub(super) fn judged_from() -> Date {
    plus(FIRST, -60)
}

/// What is left of each open bill, and whether it is held.
type Open = BTreeMap<(usize, Date), (i64, bool)>;

/// What coffer says on one day.
#[derive(Default)]
pub(super) struct Said {
    pub open: Open,
    /// Bills to come that are paid already.
    pub paid_early: BTreeSet<(usize, Date)>,
    /// The items with a caution.
    pub items: BTreeSet<usize>,
}

/// Which owed bills were looked at, and whether one was ever silent.
#[derive(Default)]
pub(super) struct Check(BTreeMap<usize, bool>);

impl Check {
    pub fn look(&mut self, life: &Life, mut said: Said, day: Date, tally: &mut Tally) {
        // One to come this week that is paid, and that coffer still holds.
        for bill in &life.owed {
            if bill.on > day
                && bill.on <= plus(day, 7)
                && bill.paid(day) >= bill.amount
                && life.items[bill.item].kind != Kind::Cash
                && !said.paid_early.contains(&(bill.item, bill.on))
            {
                said.open.insert((bill.item, bill.on), (bill.amount, true));
            }
        }
        self.count_silent(life, said.open.clone(), day);
        if day < FIRST || day >= LAST {
            return;
        }
        tally.days += 1;
        let mut is_needless = false;
        for category in 0..CATEGORIES {
            let is_here = |item: usize| life.items[item].category == category;
            let bills = life.owed.iter();
            let bills = bills.filter(|bill| is_here(bill.item) && bill.on >= judged_from());
            let owed: i64 = bills.map(|bill| bill.left(day)).sum();
            let open = said.open.iter();
            let held = open.filter(|((item, _), (_, is_held))| is_here(*item) && *is_held);
            let held: i64 = held.map(|(_, (left, _))| left).sum();
            tally.over += (held - owed).max(0);
            tally.under += (owed - held).max(0);
            is_needless |= owed == 0 && said.items.iter().any(|&item| is_here(item));
        }
        tally.needless += u64::from(is_needless);
    }

    /// A bill is silent when it is owed and neither held nor said, or when over a tenth of it
    /// more is owed than is said. One that a payment of another month closed is said under that
    /// month's name: another open bill of its category, that isn't owed and is within a quarter
    /// of its amount, speaks for it.
    fn count_silent(&mut self, life: &Life, mut open: Open, day: Date) {
        let mut missing = Vec::new();
        for (at, one) in life.owed.iter().enumerate() {
            let left = one.left(day);
            if one.on < FIRST || one.on >= LAST || left == 0 {
                continue;
            }
            let is_silent = self.0.entry(at).or_default();
            match open.remove(&(one.item, one.on)) {
                Some((said, _)) => *is_silent |= (left - said) * 10 > one.amount,
                None if left * 10 > one.amount => missing.push((left, at)),
                None => {}
            }
        }
        missing.sort_unstable_by_key(|&(left, at)| (Reverse(left), at));
        for (left, at) in missing {
            let category = life.items[life.owed[at].item].category;
            let spare = open
                .iter()
                .filter(|((item, _), _)| life.items[*item].category == category)
                .map(|(key, (said, _))| ((said - left).abs(), *key))
                .filter(|(off, _)| off * 4 <= left)
                .min();
            if let Some((_, key)) = spare {
                open.remove(&key);
            } else {
                self.0.insert(at, true);
            }
        }
    }

    pub fn end(self, life: &Life, tally: &mut Tally) {
        for (at, is_silent) in self.0 {
            let one = &life.owed[at];
            let paid: i64 = one.parts.iter().map(|part| part.1).sum();
            match one.parts.len() {
                0 => tally.never.count(is_silent),
                1 if paid < one.amount => tally.short.count(is_silent),
                1 => tally.late.count(is_silent),
                _ => {}
            }
        }
    }
}
