//! What one account's change is made of, in its own currency. The pieces add up to the change
//! exactly, because what no transaction says is a piece too, under its reason.

use std::collections::BTreeMap;

use super::links::{JudgedLeg, Meaning};
use super::stay::{Class, Stay};
use super::types::{ChangeLine, UnexplainedReason};
use crate::transactions::CategoryKind;

/// Amounts by what they are, in minor units of one currency.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Pieces {
    pub(super) saved: i128,
    pub(super) paid_down: i128,
    pub(super) earned: i128,
    pub(super) revalued: i128,
    pub(super) exchanged: i128,
    pub(super) added_or_closed: i128,
    pub(super) on_its_way: i128,
    /// Zero over the accounts of a currency: each such side has another that takes it back.
    pub(super) matched: i128,
    pub(super) unexplained: BTreeMap<UnexplainedReason, i128>,
}

impl Pieces {
    pub(super) fn not_explained(&self) -> i128 {
        self.unexplained.values().sum()
    }

    /// Everything here added up.
    pub(super) fn total(&self) -> i128 {
        self.saved
            + self.paid_down
            + self.earned
            + self.revalued
            + self.exchanged
            + self.added_or_closed
            + self.on_its_way
            + self.matched
            + self.not_explained()
    }

    pub(super) fn add(&mut self, other: &Self) {
        self.saved += other.saved;
        self.paid_down += other.paid_down;
        self.earned += other.earned;
        self.revalued += other.revalued;
        self.exchanged += other.exchanged;
        self.added_or_closed += other.added_or_closed;
        self.on_its_way += other.on_its_way;
        self.matched += other.matched;
        for (reason, minor) in &other.unexplained {
            self.leave(*reason, *minor);
        }
    }

    fn leave(&mut self, reason: UnexplainedReason, minor: i128) {
        *self.unexplained.entry(reason).or_default() += minor;
    }
}

/// An investment's change, split.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Split {
    pub(super) paid_in: i128,
    pub(super) earned: i128,
    pub(super) not_filed: i128,
    pub(super) not_filed_count: u32,
}

/// One account's change.
pub(super) struct Settled {
    pub(super) pieces: Pieces,
    /// `None` when its transactions aren't known.
    pub(super) split: Option<Split>,
}

/// The transactions of one account, by how they are filed.
#[derive(Default)]
struct Filed {
    income_or_spending: i128,
    transfers: Option<i128>,
    nowhere: Option<i128>,
    nowhere_count: u32,
}

/// What `stay` changed by, and why: `lines` and `legs` are its own.
pub(super) fn settle(stay: &Stay<'_>, lines: &[ChangeLine], legs: &[JudgedLeg]) -> Settled {
    let closed = !stay.counted_at_end;
    // Net worth keeps the last balance of an account that closed, so what left it afterwards
    // is taken off here: an account emptied by its last transfer held nothing.
    let emptied: i128 = if closed {
        let late_lines = lines.iter().filter(|line| line.late).map(|line| line.minor);
        let late_legs = legs
            .iter()
            .filter(|leg| stay.is_late(leg.on))
            .map(|leg| leg.minor);
        late_lines.chain(late_legs).map(i128::from).sum()
    } else {
        0
    };
    let mut filed = Filed::default();
    for line in lines.iter().filter(|line| closed || !line.late) {
        let minor = i128::from(line.minor);
        match line.filed {
            Some(CategoryKind::Income | CategoryKind::Expense) => filed.income_or_spending += minor,
            Some(CategoryKind::Transfer) => *filed.transfers.get_or_insert(0) += minor,
            None => {
                *filed.nowhere.get_or_insert(0) += minor;
                filed.nowhere_count = filed.nowhere_count.saturating_add(line.count);
            }
        }
    }

    let mut pieces = Pieces::default();
    let (mut linked, mut early, mut outside) = (0_i128, 0_i128, Vec::new());
    for leg in legs {
        match leg.meaning {
            Meaning::OfTheLoan => continue,
            Meaning::Outside => {
                // Before the first balance it is part of what the account arrived with.
                if !stay.is_early(leg.on) {
                    outside.push(leg);
                }
                continue;
            }
            _ => {}
        }
        let minor = i128::from(leg.minor);
        linked += minor;
        if stay.is_early(leg.on) {
            early += minor;
        }
        place_leg(&mut pieces, stay.class, leg);
    }

    let end = i128::from(stay.end) + emptied;
    let start = i128::from(stay.start);
    if !stay.counted_at_start {
        pieces.added_or_closed += start - early;
    }
    if closed {
        pieces.added_or_closed -= end;
    }
    let rest = end - start - (linked - early);
    let split = place_rest(&mut pieces, stay, rest, &filed, &outside);
    let split = split.map(|split| Split {
        paid_in: split.paid_in + linked,
        ..split
    });
    Settled { pieces, split }
}

fn place_leg(pieces: &mut Pieces, class: Class, leg: &JudgedLeg) {
    let minor = i128::from(leg.minor);
    match leg.meaning {
        Meaning::Matched { difference } => {
            let difference = i128::from(difference);
            pieces.matched += minor - difference;
            if difference == 0 {
                return;
            }
            // A fee kept on the way, when the whole transaction is filed as spending.
            if class == Class::Everyday && leg.filed_minor == leg.minor {
                pieces.saved += difference;
            } else {
                pieces.leave(UnexplainedReason::LinkedSidesDiffer, difference);
            }
        }
        Meaning::OnItsWay => pieces.on_its_way += minor,
        Meaning::Exchanged => pieces.exchanged += minor,
        Meaning::ExchangeNotChecked => pieces.leave(UnexplainedReason::ExchangeNotChecked, minor),
        Meaning::SentToLoan => pieces.saved += minor,
        Meaning::Outside | Meaning::OfTheLoan => {}
    }
}

/// Places `rest`, the change without its linked sides, by what the account is. The split's
/// `paid_in` has no linked side yet but those from `outside`.
fn place_rest(
    pieces: &mut Pieces,
    stay: &Stay<'_>,
    rest: i128,
    filed: &Filed,
    outside: &[&JudgedLeg],
) -> Option<Split> {
    // Why nothing is known of this account but its balances.
    let unknown = match (stay.details.readable, stay.details.first_payment_on) {
        (false, _) => Some(UnexplainedReason::TransactionsNotVisible),
        (true, None) => Some(UnexplainedReason::BalancesOnly),
        (true, Some(_)) => None,
    };
    match stay.class {
        Class::Valued => pieces.revalued += rest,
        Class::Loan => pieces.paid_down += rest,
        Class::Everyday | Class::Invested => {
            if let Some(reason) = unknown {
                if rest != 0 {
                    pieces.leave(reason, rest);
                }
                return None;
            }
            let mut crossed = 0_i128;
            for leg in outside {
                let (minor, said) = (i128::from(leg.minor), i128::from(leg.filed_minor));
                crossed += minor;
                let said = if stay.class == Class::Everyday {
                    said
                } else {
                    0
                };
                pieces.saved += said;
                if minor != said {
                    pieces.leave(UnexplainedReason::MovedOutside, minor - said);
                }
            }
            if let Some(minor) = filed.nowhere {
                pieces.leave(UnexplainedReason::NotFiled, minor);
            }
            let transfers = filed.transfers.unwrap_or(0);
            let nowhere = filed.nowhere.unwrap_or(0);
            if stay.class == Class::Invested {
                let earned = rest - crossed - transfers - nowhere;
                pieces.saved += transfers;
                pieces.earned += earned;
                return Some(Split {
                    paid_in: crossed + transfers,
                    earned,
                    not_filed: nowhere,
                    not_filed_count: filed.nowhere_count,
                });
            }
            pieces.saved += filed.income_or_spending;
            if let Some(minor) = filed.transfers {
                pieces.leave(UnexplainedReason::TransferNotLinked, minor);
            }
            let differs = rest - crossed - transfers - nowhere - filed.income_or_spending;
            if differs != 0 {
                pieces.leave(UnexplainedReason::BalanceDiffers, differs);
            }
        }
    }
    None
}
