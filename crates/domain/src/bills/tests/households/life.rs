//! A made-up household: its bills, what was really paid of each and when, and its purchases.

use jiff::ToSpan;
use jiff::civil::{Date, date};

use crate::plan::{IntervalUnit, PlanSchedule};

pub(super) const FROM: Date = date(2025, 8, 1);
/// The year that is measured. What is before lets the links settle in.
pub(super) const FIRST: Date = date(2026, 1, 1);
pub(super) const LAST: Date = date(2027, 1, 1);
pub(super) const END: Date = date(2027, 3, 1);
pub(super) const CATEGORIES: usize = 4;

pub(super) fn plus(on: Date, days: i64) -> Date {
    on.checked_add(days.days()).unwrap()
}

pub(super) fn months_on(on: Date, months: i64) -> Date {
    on.first_of_month().checked_add(months.months()).unwrap()
}

/// Numbers that follow from a seed.
pub(super) struct Dice(pub u64);

impl Dice {
    pub fn roll(&mut self, from: i64, to: i64) -> i64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        from + i64::try_from(z % u64::try_from(to - from + 1).unwrap()).unwrap()
    }

    pub fn percent(&mut self, chance: i64) -> bool {
        self.roll(1, 100) <= chance
    }

    /// A place in a list, the last included.
    fn place(&mut self, last: i64) -> usize {
        usize::try_from(self.roll(0, last)).unwrap()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Rent,
    Electricity,
    Phone,
    Internet,
    /// Its biller also sells other things.
    Subscription,
    /// Cancelled during the year, which nobody tells coffer.
    Gym,
    /// A cleaner paid in cash, which coffer never sees.
    Cash,
    Yearly,
    /// Often paid in two parts.
    Halves,
    Weekly,
    /// Of the phone's biller.
    Twin,
    Water,
}

/// How likely a household has each kind, in percent.
const KINDS: [(Kind, i64); 12] = [
    (Kind::Rent, 90),
    (Kind::Electricity, 90),
    (Kind::Phone, 100),
    (Kind::Internet, 90),
    (Kind::Subscription, 50),
    (Kind::Gym, 30),
    (Kind::Cash, 30),
    (Kind::Yearly, 60),
    (Kind::Halves, 30),
    (Kind::Weekly, 40),
    (Kind::Twin, 30),
    (Kind::Water, 50),
];

/// A name on a payment. From this number on it is a biller's, below a shop's.
pub(super) const BILLERS: u32 = 100;
/// The text that bills and purchases share where names are mixed.
const SHARED_TEXT: u32 = 60;

pub(super) struct Item {
    pub kind: Kind,
    pub category: usize,
    pub amount: i64,
    pub name: Option<u32>,
    pub cancelled: Option<Date>,
}

/// One date of an item, and what was really paid of it, in the plan's amount.
pub(super) struct Owed {
    pub item: usize,
    pub on: Date,
    pub amount: i64,
    pub parts: Vec<(Date, i64)>,
}

impl Owed {
    pub fn paid(&self, day: Date) -> i64 {
        let paid = self.parts.iter().filter(|part| part.0 <= day);
        paid.map(|part| part.1).sum()
    }

    pub fn left(&self, day: Date) -> i64 {
        if self.on > day {
            0
        } else {
            (self.amount - self.paid(day)).max(0)
        }
    }
}

pub(super) struct Row {
    pub posted: Date,
    pub amount: i64,
    pub name: Option<u32>,
    /// The bill it really paid.
    pub pays: Option<usize>,
    first: Option<usize>,
    filed: Date,
    then: Option<usize>,
}

impl Row {
    fn new(posted: Date, amount: i64, name: Option<u32>, category: usize) -> Self {
        Self {
            posted,
            amount,
            name,
            pays: None,
            first: Some(category),
            filed: posted,
            then: Some(category),
        }
    }

    pub fn category(&self, day: Date) -> Option<usize> {
        if day < self.filed {
            self.first
        } else {
            self.then
        }
    }
}

pub(super) struct Life {
    pub items: Vec<Item>,
    pub owed: Vec<Owed>,
    pub rows: Vec<Row>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Names {
    /// Each biller has its own.
    Clear,
    /// 65 % have, 20 % share a text with purchases, 15 % have none.
    Mixed,
    None,
}

/// Three sources of numbers: with names and odd payments on their own, the other payments are the
/// same whatever the names.
struct Chance {
    dice: Dice,
    called: Dice,
    odd: Dice,
    names: Names,
}

pub(super) fn life(seed: u64, names: Names) -> Life {
    let mut chance = Chance {
        dice: Dice(seed.wrapping_mul(0x0123_4567_89AB_CDEF) ^ 0x55),
        called: Dice(seed.wrapping_mul(0x9E37_79B9) ^ 0xABCD_EF01),
        odd: Dice(seed.wrapping_mul(0x0051_7CC1_B727) ^ 0x0DD),
        names,
    };
    let mut life = Life {
        items: Vec::new(),
        owed: Vec::new(),
        rows: Vec::new(),
    };
    let budgeted = if chance.dice.percent(60) {
        chance.dice.place(2)
    } else {
        3
    };
    for (kind, percent) in KINDS {
        chance.add_item(&mut life, kind, percent);
    }
    // The budget's amount, which nothing here reads.
    chance.dice.roll(10_000, 40_000);
    for category in 0..CATEGORIES {
        chance.add_purchases(&mut life, category, category == budgeted);
    }
    chance.misfile(&mut life);
    life.rows.sort_by_key(|row| (row.posted, row.amount));
    life
}

impl Chance {
    fn amount(&mut self, kind: Kind) -> i64 {
        let dice = &mut self.dice;
        let amount = match kind {
            Kind::Rent => dice.roll(60, 120) * 1_000,
            Kind::Electricity => dice.roll(50, 120) * 100,
            Kind::Phone => dice.roll(15, 40) * 100 - 1,
            Kind::Internet => dice.roll(25, 50) * 100 - 1,
            Kind::Subscription => dice.roll(5, 15) * 100 - 1,
            Kind::Gym => dice.roll(25, 60) * 100,
            Kind::Cash => dice.roll(8, 16) * 500,
            Kind::Yearly => dice.roll(20_000, 80_000),
            Kind::Halves => dice.roll(4, 10) * 2_000,
            Kind::Weekly => dice.roll(4, 12) * 500,
            Kind::Twin => dice.roll(1_500, 4_000),
            Kind::Water => dice.roll(30, 70) * 100,
        };
        let is_rounded = matches!(kind, Kind::Phone | Kind::Internet | Kind::Gym);
        if is_rounded && dice.percent(30) {
            (amount + 250) / 500 * 500
        } else {
            amount
        }
    }

    /// The biller's name on the item's payments.
    fn biller(&mut self, life: &Life, kind: Kind) -> Option<u32> {
        let own = Some(BILLERS + u32::try_from(life.items.len()).unwrap());
        let luck = self.called.roll(1, 100);
        let mut items = life.items.iter();
        let own = match items.find(|one| kind == Kind::Twin && one.kind == Kind::Phone) {
            Some(phone) => phone.name.or(own),
            None => own,
        };
        match self.names {
            Names::Clear => own,
            Names::Mixed if luck <= 65 => own,
            Names::Mixed if luck <= 85 => Some(SHARED_TEXT),
            Names::Mixed | Names::None => None,
        }
    }

    fn add_item(&mut self, life: &mut Life, kind: Kind, percent: i64) {
        let is_there = self.dice.percent(percent);
        let category = self.dice.place(2);
        let amount = self.amount(kind);
        let dice = &mut self.dice;
        let swing = match kind {
            Kind::Electricity => [10, 20, 40][dice.place(2)],
            Kind::Water => 10,
            _ => 0,
        };
        // A price rise that nobody puts in the plan.
        let rises = matches!(kind, Kind::Phone | Kind::Internet) && dice.percent(35);
        let rise = (plus(FIRST, dice.roll(0, 300)), dice.roll(5, 30));
        let cancelled = (kind == Kind::Gym).then(|| plus(FIRST, dice.roll(20, 300)));
        let start = plus(FROM, dice.roll(0, 27));
        let every = |every, unit, anchor_on| PlanSchedule::Recurring {
            every,
            unit,
            anchor_on,
            end_on: None,
        };
        let schedule = match kind {
            Kind::Cash | Kind::Weekly => every(1, IntervalUnit::Weeks, plus(FROM, dice.roll(0, 6))),
            Kind::Yearly => every(1, IntervalUnit::Years, plus(FIRST, dice.roll(0, 330))),
            Kind::Water => every(2, IntervalUnit::Months, start),
            _ => every(1, IntervalUnit::Months, start),
        };
        let name = self.biller(life, kind);
        let item = Item {
            kind,
            category,
            amount,
            name,
            cancelled,
        };
        for on in schedule.occurrences(FROM, date(2027, 4, 1)) {
            let rise = (rises && on >= rise.0).then_some(rise.1);
            // The dice roll for an item that isn't there too.
            let (parts, rows) = self.pay(&item, on, swing, rise);
            if is_there {
                let pays = Some(life.owed.len());
                life.rows
                    .extend(rows.into_iter().map(|row| Row { pays, ..row }));
                life.owed.push(Owed {
                    item: life.items.len(),
                    on,
                    amount,
                    parts,
                });
            }
        }
        if is_there {
            life.items.push(item);
            if kind == Kind::Subscription {
                self.add_sales(life, name, category);
            }
        }
    }

    /// What was paid of one date, and the payments coffer sees of it.
    fn pay(
        &mut self,
        item: &Item,
        on: Date,
        swing: i64,
        rise: Option<i64>,
    ) -> (Vec<(Date, i64)>, Vec<Row>) {
        let (dice, odd) = (&mut self.dice, &mut self.odd);
        let (fate, late, soon) = (dice.roll(1, 100), dice.roll(8, 45), dice.roll(-3, 4));
        let off = dice.roll(-swing * 10, swing * 10);
        let is_split = item.kind == Kind::Halves && dice.percent(40);
        let second = dice.roll(10, 20);
        let is_uneven = dice.percent(40);
        let first_share = odd.roll(20, 90);
        let varies = matches!(item.kind, Kind::Electricity | Kind::Water | Kind::Cash);
        let is_short = odd.percent(2) && !is_split && !varies && rise.is_none();
        let short_share = odd.roll(50, 97);
        let (is_long, long) = (odd.percent(17), odd.roll(61, 110));
        if item.kind == Kind::Cash || item.cancelled.is_some_and(|day| on >= day) {
            return (vec![(on, item.amount)], Vec::new());
        }
        // 3 % are never paid, 6 % late.
        let posted = match fate {
            ..=3 => return (Vec::new(), Vec::new()),
            4..=9 => plus(on, if is_long { long } else { late }),
            _ => plus(on, soon),
        };
        let paid = item.amount * (1_000 + off) / 1_000;
        let paid = rise.map_or(paid, |by| paid * (100 + by) / 100);
        let shares = match (is_split, is_uneven) {
            (true, true) => vec![(0, first_share), (second, 100 - first_share)],
            (true, false) => vec![(0, 50), (second, 50)],
            (false, _) => vec![(0, if is_short { short_share } else { 100 })],
        };
        let mut parts = Vec::new();
        let mut rows = Vec::new();
        for (days, share) in shares {
            let day = plus(posted, days);
            parts.push((day, item.amount * share / 100));
            rows.push(Row::new(day, paid * share / 100, item.name, item.category));
        }
        (parts, rows)
    }

    /// What the subscription's biller sells besides.
    fn add_sales(&mut self, life: &mut Life, name: Option<u32>, category: usize) {
        let dice = &mut self.dice;
        let shop = if dice.percent(50) {
            category
        } else {
            dice.place(3)
        };
        let is_rare = dice.percent(50);
        for ahead in 0..19 {
            let count = if is_rare {
                dice.roll(-3, 1).max(0)
            } else {
                dice.roll(0, 4)
            };
            for _ in 0..count {
                let posted = plus(months_on(FROM, ahead), dice.roll(0, 27));
                life.rows
                    .push(Row::new(posted, dice.roll(500, 9_000), name, shop));
            }
        }
    }

    fn add_purchases(&mut self, life: &mut Life, category: usize, is_budgeted: bool) {
        for ahead in 0..19 {
            let count = if is_budgeted {
                self.dice.roll(3, 7)
            } else {
                self.dice.roll(0, 2)
            };
            for _ in 0..count {
                let posted = plus(months_on(FROM, ahead), self.dice.roll(0, 27));
                let mut amount = self.dice.roll(500, 9_000);
                if self.dice.percent(15) {
                    amount = (amount + 250) / 500 * 500;
                }
                let name = self.shop();
                life.rows.push(Row::new(posted, amount, name, category));
            }
        }
    }

    fn shop(&mut self) -> Option<u32> {
        let called = &mut self.called;
        let shop = if called.percent(60) {
            called.roll(1, 8)
        } else {
            called.roll(9, 40)
        };
        let shop = Some(u32::try_from(shop).unwrap());
        let luck = called.roll(1, 100);
        match self.names {
            Names::Clear => shop,
            Names::Mixed if luck <= 50 => shop,
            Names::Mixed if luck <= 80 => Some(SHARED_TEXT),
            Names::Mixed | Names::None => None,
        }
    }

    /// 8 % are filed by nobody and 4 % at random. Half of these are put right in 1 to 3 weeks.
    fn misfile(&mut self, life: &mut Life) {
        let dice = &mut self.dice;
        for row in &mut life.rows {
            let (luck, is_fixed) = (dice.roll(1, 100), dice.percent(50));
            let (after, other) = (dice.roll(7, 21), dice.place(3));
            let wrong = match luck {
                ..=8 => None,
                9..=12 => Some(other),
                _ => continue,
            };
            row.first = wrong;
            row.filed = plus(row.posted, after);
            if !is_fixed {
                row.then = wrong;
            }
        }
    }
}
