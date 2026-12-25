//! What the bank knows of a card, and what its files say so far.

use std::collections::BTreeMap;

use coffer_domain::ids::{AccountId, TransactionId};
use coffer_store::{ImportedFields, TransactionRecord};
use jiff::Span;
use jiff::civil::{Date, date};

/// Repeatable chance (`SplitMix64`).
pub(super) struct Chance(pub(super) u64);

impl Chance {
    /// A number below `many`.
    pub(super) fn below(&mut self, many: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        usize::try_from((mixed ^ (mixed >> 31)) % u64::try_from(many).unwrap()).unwrap()
    }

    pub(super) fn one_in(&mut self, many: usize) -> bool {
        self.below(many) == 0
    }

    pub(super) fn of<T: Clone>(&mut self, some: &[T]) -> T {
        some[self.below(some.len())].clone()
    }

    fn amount(&mut self) -> i64 {
        -1200 - 60 * i64::try_from(self.below(9)).unwrap()
    }
}

/// What a line or a purchase says: the day made, the day cleared, the amount, the wording, the
/// buyer.
pub(super) type Says = (Date, Date, i64, String, String);

const WORDINGS: [&str; 3] = ["CAFE", "STORE", "BAKERY"];
const BUYERS: [&str; 3] = ["Ada", "Bea", ""];

pub(super) fn says(one: &TransactionRecord) -> Says {
    let buyer = one.buyer.as_ref().map(|one| one.as_str().to_owned());
    (
        one.transacted_on.unwrap_or(one.posted_on),
        one.posted_on,
        one.amount_minor,
        one.raw_description.as_str().to_owned(),
        buyer.unwrap_or_default(),
    )
}

pub(super) fn recorded(one: &ImportedFields) -> Says {
    let buyer = one.buyer.as_ref().map(|one| one.as_str().to_owned());
    (
        one.transacted_on.unwrap(),
        one.posted_on,
        one.amount_minor,
        one.description.as_str().to_owned(),
        buyer.unwrap_or_default(),
    )
}

pub(super) fn row((made, cleared, minor, wording, buyer): &Says) -> String {
    let (whole, part) = (-minor / 100, -minor % 100);
    format!("{made},{cleared},{wording},,Bought,{whole}.{part:02},{buyer}")
}

pub(super) type Purchases = BTreeMap<TransactionId, TransactionRecord>;

/// How many purchases show `look`.
pub(super) fn showing(all: &Purchases, look: &Says) -> usize {
    all.values().filter(|one| says(one) == *look).count()
}

/// A purchase as the bank knows it: all that it ever said of it, the last said last.
pub(super) struct Meant {
    pub(super) versions: Vec<Says>,
    /// The version that a file brought last.
    pub(super) landed: Option<usize>,
}

impl Meant {
    pub(super) fn now(&self) -> &Says {
        self.versions.last().unwrap()
    }

    fn brought(&self) -> Option<&Says> {
        self.landed.map(|version| &self.versions[version])
    }
}

/// The purchases a file lists, by their position in the bank, and what it says of each.
pub(super) type Listed = Vec<(usize, Says)>;

pub(super) struct Card {
    pub(super) account: AccountId,
    pub(super) bank: Vec<Meant>,
    pub(super) files: Vec<Listed>,
}

impl Card {
    /// A card with a purchase of its own that no file listed yet, and up to 5 others.
    pub(super) fn new(chance: &mut Chance, account: AccountId, first: Says) -> Self {
        let mut card = Self {
            account,
            bank: vec![Meant {
                versions: vec![first],
                landed: None,
            }],
            files: Vec::new(),
        };
        card.land(card.all());
        for _ in 0..=chance.below(4) {
            card.buy(chance);
        }
        card
    }

    fn is_new(&self, one: &Says) -> bool {
        !self.bank.iter().any(|meant| meant.versions.contains(one))
    }

    /// Now and then it says of a purchase exactly what it says of another, or said of one before
    /// it corrected that.
    pub(super) fn buy(&mut self, chance: &mut Chance) {
        let new = if chance.one_in(3) {
            let of = chance.below(self.bank.len());
            chance.of(&self.bank[of].versions)
        } else {
            loop {
                let made = date(2026, 11, 20 + i8::try_from(chance.below(3)).unwrap());
                let later = i64::try_from(chance.below(2)).unwrap();
                let one = (
                    made,
                    made + Span::new().days(later),
                    chance.amount(),
                    chance.of(&WORDINGS).to_owned(),
                    chance.of(&BUYERS).to_owned(),
                );
                if self.is_new(&one) {
                    break one;
                }
            }
        };
        self.bank.push(Meant {
            versions: vec![new],
            landed: None,
        });
    }

    /// Corrects one thing of a purchase, once between two files that list it.
    pub(super) fn correct(&mut self, chance: &mut Chance) {
        let at = chance.below(self.bank.len());
        let meant = &self.bank[at];
        if meant.landed.is_some_and(|at| at + 1 < meant.versions.len()) {
            return;
        }
        let mut new = meant.now().clone();
        match chance.below(6) {
            0 => new.1 += Span::new().days(1),
            1 => chance.of(&WORDINGS).clone_into(&mut new.3),
            2 => chance.of(&BUYERS).clone_into(&mut new.4),
            _ => new.2 = chance.amount(),
        }
        if self.is_new(&new) {
            let meant = &mut self.bank[at];
            if meant.landed.is_none() {
                // Nobody ever saw what it said before.
                meant.versions.clear();
            }
            meant.versions.push(new);
        }
    }

    /// Every purchase.
    pub(super) fn all(&self) -> Listed {
        let bank = self.bank.iter().enumerate();
        bank.map(|(at, meant)| (at, meant.now().clone())).collect()
    }

    /// Every purchase of some days, in any order.
    pub(super) fn export(&self, chance: &mut Chance) -> Listed {
        let mut listed = self.all();
        if chance.one_in(2) {
            let days: Vec<Date> = listed.iter().map(|(_, says)| says.1).collect();
            let (one, other) = (chance.of(&days), chance.of(&days));
            let within = one.min(other)..=one.max(other);
            listed.retain(|(_, says)| within.contains(&says.1));
        }
        for at in (1..listed.len()).rev() {
            listed.swap(at, chance.below(at + 1));
        }
        listed
    }

    /// A file that lists `listed` was imported.
    pub(super) fn land(&mut self, listed: Listed) {
        for (at, _) in &listed {
            let meant = &mut self.bank[*at];
            meant.landed = Some(meant.versions.len() - 1);
        }
        self.files.push(listed);
    }

    /// How many purchases say `look`, by the files so far: as many as one file listed side by
    /// side, but for those that a later one corrected. Equal ones that no file lists together
    /// can't be told apart.
    pub(super) fn told_of(&self, look: &Says) -> usize {
        let still =
            |(at, says): &&(usize, Says)| says == look && self.bank[*at].brought() == Some(look);
        let files = self.files.iter();
        let told = files.map(|listed| listed.iter().filter(still).count());
        told.max().unwrap_or_default()
    }

    /// The most lines that say `look` in one file.
    pub(super) fn most(&self, look: &Says) -> usize {
        let files = self.files.iter();
        let lines = files.map(|listed| listed.iter().filter(|(_, says)| says == look).count());
        lines.max().unwrap_or_default()
    }

    /// Whether the bank said `look` of a purchase that it never corrected to `now`.
    pub(super) fn said_of_another(&self, look: &Says, now: &Says) -> bool {
        self.bank.iter().any(|meant| {
            let mut versions = meant.versions.iter();
            versions.any(|one| one == look) && !versions.any(|one| one == now)
        })
    }

    /// Whether the bank said `old` of a purchase, and `new` of the same one later.
    pub(super) fn corrected(&self, old: &Says, new: &Says) -> bool {
        self.bank.iter().any(|meant| {
            let mut versions = meant.versions.iter();
            versions.any(|one| one == old) && versions.any(|one| one == new)
        })
    }
}
