//! What the rules read: items with their dates, payments, links, and what people said.

use jiff::civil::Date;

use super::names::{BillName, PaymentWords};
use crate::ids::{CategoryId, PlannedItemId, TransactionId};
use crate::money::Money;

/// A bill: one due date of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BillId {
    pub item: PlannedItemId,
    pub on: Date,
}

/// Everything the rules read, for one day.
#[derive(Debug, Clone)]
pub struct BillsInput {
    pub day: Date,
    pub items: Vec<BillItem>,
    /// Posted payments that the balance shows. One that is pending, withdrawn by its bank or a
    /// transfer between counted accounts is left out, and its links then count for nothing. One
    /// posted after `day` isn't read.
    pub payments: Vec<BillPayment>,
    pub links: Vec<BillLink>,
    /// At most one for each bill.
    pub answers: Vec<BillAnswer>,
    pub refusals: Vec<BillRefusal>,
    pub lent: Vec<BillLent>,
}

/// A planned item that is a bill, recurring or not.
#[derive(Debug, Clone)]
pub struct BillItem {
    pub item: PlannedItemId,
    /// Its dates, past and to come, at least to
    /// [`SAME_AMOUNT_DAYS`](super::SAME_AMOUNT_DAYS) after the day. Later ones change no link.
    /// None for a paused item, whose names still say that a payment isn't another's.
    pub dates: Vec<DueDate>,
    /// Dates before this one are history: they owe nothing and are never linked.
    pub owed_from: Date,
    /// The names a member confirmed. A proposed one does nothing, so it isn't given.
    pub names: Vec<BillName>,
    /// From this date on nobody can see this item's payments here.
    pub paid_outside_from: Option<Date>,
    /// Matching this item failed: its links stay, and nothing is linked to it meanwhile.
    pub matching_failed: bool,
}

/// One date of an item, with what the plan said for its month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueDate {
    pub on: Date,
    /// A positive amount.
    pub amount: Money,
    pub category: Option<CategoryId>,
}

/// Money that left an account.
#[derive(Debug, Clone)]
pub struct BillPayment {
    pub transaction: TransactionId,
    pub posted_on: Date,
    /// What was paid, as a positive amount. One that isn't positive pays nothing.
    pub amount: Money,
    /// The words of the payee and the description as the bank sent them.
    pub words: PaymentWords,
    /// Where it is filed: one part, or one for each split, adding up to `amount`.
    pub parts: Vec<PaymentPart>,
    /// It is flagged as a possible duplicate, so only a person can say it paid anything.
    pub may_be_duplicate: bool,
}

/// A part of a payment, in the payment's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaymentPart {
    /// `None` while nobody filed it.
    pub category: Option<CategoryId>,
    pub amount_minor: i64,
}

/// This transaction paid this much of that bill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillLink {
    pub transaction: TransactionId,
    pub bill: BillId,
    /// In the payment's currency.
    pub amount_minor: i64,
    pub basis: LinkBasis,
}

/// Why a link was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkBasis {
    Member,
    Agent,
    /// coffer read a confirmed name.
    Name,
    /// coffer read the amount, to the cent.
    Exact,
}

/// Whose word something is, the lightest first (rule 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Weight {
    Coffer,
    Agent,
    Member,
}

impl Weight {
    /// Whether this word may take the place of an `earlier` one: never of a heavier one.
    #[must_use]
    pub fn may_replace(self, earlier: Self) -> bool {
        self >= earlier
    }
}

impl LinkBasis {
    #[must_use]
    pub fn weight(self) -> Weight {
        match self {
            Self::Member => Weight::Member,
            Self::Agent => Weight::Agent,
            Self::Name | Self::Exact => Weight::Coffer,
        }
    }
}

/// What somebody said of one bill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillAnswer {
    pub bill: BillId,
    pub said: BillSaid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillSaid {
    /// What was paid in part was all of it. It closes nothing while no payment counts.
    PaidInFull,
    PaidAnotherWay,
    Skipped,
    /// It holds what the links leave. Said of a bill that a payment closed, as after a refund,
    /// whoever writes it refuses that payment too, so that the bill is held in full.
    StillOwed,
}

/// "This payment isn't that item's."
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BillRefusal {
    pub transaction: TransactionId,
    pub item: PlannedItemId,
}

/// What a cover takes from one bill, in the bill's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillLent {
    pub bill: BillId,
    pub amount_minor: i64,
}
