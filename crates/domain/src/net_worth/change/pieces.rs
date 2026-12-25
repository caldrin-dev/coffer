//! What one account's change is made of, in its own currency. The pieces add up to the change
//! exactly, because what no transaction says is a piece too, under its reason.

use std::collections::BTreeMap;

use super::links::{Apart, JudgedLeg, Meaning};
use super::stay::{Class, Stay};
use super::types::{ChangeLine, ChangePosted, UnexplainedReason};
use crate::transactions::CategoryKind;

/// Amounts by what they are, in minor units of one currency.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Pieces {
    pub(super) saved: i128,
    pub(super) paid_in_unlinked: i128,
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
            + self.paid_in_unlinked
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
        self.paid_in_unlinked += other.paid_in_unlinked;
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

/// Money in and money out, apart, since the two together can hide each other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Flow {
    into: i128,
    /// Negative.
    out: i128,
    count: u32,
}

impl Flow {
    fn of(line: &ChangeLine) -> Self {
        Self {
            into: i128::from(line.minor_in),
            out: i128::from(line.minor_out),
            count: line.count,
        }
    }

    fn add(&mut self, other: Self) {
        self.into += other.into;
        self.out += other.out;
        self.count = self.count.saturating_add(other.count);
    }

    fn net(self) -> i128 {
        self.into + self.out
    }
}

/// An investment's change, split.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Split {
    pub(super) paid_in: i128,
    pub(super) earned: i128,
    /// What it can have earned, by what isn't known of its transactions.
    pub(super) earned_from: i128,
    pub(super) earned_to: i128,
    pub(super) not_filed_count: u32,
}

/// One account's change.
#[derive(Default)]
pub(super) struct Settled {
    pub(super) pieces: Pieces,
    /// `None` when its transactions aren't known.
    pub(super) split: Option<Split>,
}

/// The transactions of one account that no link explains, by how they are filed.
#[derive(Default)]
struct Filed {
    /// Income and spending.
    named: i128,
    transfers: Flow,
    nowhere: Flow,
    /// Filed, and possibly another transaction listed again.
    doubted: Flow,
}

impl Filed {
    fn new(lines: &[ChangeLine], class: Class) -> Self {
        let mut filed = Self::default();
        for line in lines {
            let flow = Flow::of(line);
            match line.filed {
                None => filed.nowhere.add(flow),
                // A dividend is earned however often it is listed: the balance says how much.
                Some(CategoryKind::Income | CategoryKind::Expense)
                    if !line.doubted || class == Class::Invested =>
                {
                    filed.named += flow.net();
                }
                Some(_) if line.doubted => filed.doubted.add(flow),
                Some(_) => filed.transfers.add(flow),
            }
        }
        filed
    }
}

/// What `stay` changed by, and why: `lines` and `legs` are its own.
pub(super) fn settle(stay: &Stay<'_>, lines: &[ChangeLine], legs: &[JudgedLeg]) -> Settled {
    // Net worth keeps the last balance of an account that closed, so what left it afterwards
    // is taken off here: an account emptied by its last transfer held nothing.
    let swept_lines = lines
        .iter()
        .filter(|line| line.posted == ChangePosted::Swept);
    let swept_legs = legs.iter().filter(|leg| leg.on > stay.window.shown);
    let swept: i128 = swept_lines.map(|line| Flow::of(line).net()).sum::<i128>()
        + swept_legs.map(|leg| leg.minor).sum::<i128>();

    let mut settled = Settled::default();
    let pieces = &mut settled.pieces;
    let (mut linked, mut early, mut repaid) = (0_i128, 0_i128, 0_i128);
    let mut outside = Vec::new();
    for leg in legs {
        if leg.meaning == Meaning::Outside {
            // Before the first balance it is part of what the account arrived with.
            if !stay.is_early(leg.on) {
                outside.push(leg);
            }
            continue;
        }
        linked += leg.minor;
        if stay.is_early(leg.on) {
            early += leg.minor;
        }
        if leg.pays_loan {
            repaid += leg.minor;
        }
        place_leg(pieces, leg);
    }
    // What a loan was paid is spent, and is less owed.
    pieces.saved -= repaid;
    pieces.paid_down += repaid;

    let (start, end) = (i128::from(stay.start), i128::from(stay.end) + swept);
    if stay.opening.is_none() {
        pieces.added_or_closed += start - early;
    }
    if stay.closing.is_none() {
        pieces.added_or_closed -= end;
    }
    let rest = end - start - (linked - early);
    let filed = Filed::new(lines, stay.class);
    place_rest(&mut settled, stay, rest, &filed, &outside);
    if let Some(split) = &mut settled.split {
        split.paid_in += linked;
    }
    settled
}

fn place_leg(pieces: &mut Pieces, leg: &JudgedLeg) {
    let mut kept_apart = |apart: Apart, reason| {
        pieces.saved += apart.filed;
        if apart.minor != apart.filed {
            pieces.leave(reason, apart.minor - apart.filed);
        }
        leg.minor - apart.minor
    };
    match leg.meaning {
        Meaning::Matched(apart) => {
            let matched = kept_apart(apart, UnexplainedReason::LinkedSidesDiffer);
            pieces.matched += matched;
        }
        Meaning::Exchanged(apart) => {
            let exchanged = kept_apart(apart, UnexplainedReason::ExchangeSidesDiffer);
            pieces.exchanged += exchanged;
        }
        Meaning::OnItsWay => pieces.on_its_way += leg.minor,
        Meaning::ExchangeNotChecked => {
            pieces.leave(UnexplainedReason::ExchangeNotChecked, leg.minor);
        }
        Meaning::Outside => {}
    }
}

/// Places `rest`, the change without its linked sides, by what the account is. The split's
/// `paid_in` has no linked side yet but those from `outside`.
fn place_rest(
    settled: &mut Settled,
    stay: &Stay<'_>,
    rest: i128,
    filed: &Filed,
    outside: &[&JudgedLeg],
) {
    let pieces = &mut settled.pieces;
    let unknown = match stay.class {
        // Somebody enters what a home is worth, so its balances say it all.
        Class::Valued => {
            pieces.revalued += rest;
            return;
        }
        _ if !stay.details.readable => Some(UnexplainedReason::TransactionsNotVisible),
        Class::Loan => {
            pieces.paid_down += rest;
            return;
        }
        Class::Everyday | Class::Invested => {
            (!stay.is_covered()).then_some(UnexplainedReason::BalancesOnly)
        }
    };
    if let Some(reason) = unknown {
        if rest != 0 {
            pieces.leave(reason, rest);
        }
        return;
    }
    let mut crossed = 0_i128;
    for leg in outside {
        crossed += leg.minor;
        let said = match stay.class {
            Class::Everyday => leg.filed_minor,
            _ => 0,
        };
        pieces.saved += said;
        if leg.minor != said {
            pieces.leave(UnexplainedReason::MovedOutside, leg.minor - said);
        }
    }
    let rest = rest - crossed - filed.transfers.net();
    if stay.class == Class::Invested {
        pieces.paid_in_unlinked += filed.transfers.net();
        // Each of these may be money that crossed the account's border, or its own doing.
        let mut unsure = filed.nowhere;
        unsure.add(filed.doubted);
        let (earned_from, earned_to) = (rest - unsure.into, rest - unsure.out);
        let earned = 0_i128.clamp(earned_from, earned_to);
        pieces.earned += earned;
        if unsure.count > 0 {
            let reason = if filed.nowhere.count > 0 {
                UnexplainedReason::NotFiled
            } else {
                UnexplainedReason::PossibleDuplicate
            };
            pieces.leave(reason, rest - earned);
        }
        settled.split = Some(Split {
            paid_in: crossed + filed.transfers.net(),
            earned,
            earned_from,
            earned_to,
            not_filed_count: filed.nowhere.count,
        });
        return;
    }
    pieces.saved += filed.named;
    for (reason, flow) in [
        (UnexplainedReason::TransferNotLinked, filed.transfers),
        (UnexplainedReason::NotFiled, filed.nowhere),
        (UnexplainedReason::PossibleDuplicate, filed.doubted),
    ] {
        if flow.count > 0 {
            pieces.leave(reason, flow.net());
        }
    }
    let differs = rest - filed.nowhere.net() - filed.doubted.net() - filed.named;
    if differs != 0 {
        pieces.leave(UnexplainedReason::BalanceDiffers, differs);
    }
}
