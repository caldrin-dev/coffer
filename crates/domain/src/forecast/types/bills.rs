//! What the answers will say of bills once they read each bill's payments and answers (bill
//! matching design §8). Documented ahead, so that a client can be ready: nothing makes one yet.

use jiff::civil::Date;
use serde::Serialize;

use super::LineSource;
use crate::bills::BillState;
use crate::ids::{CategoryId, PlannedItemId, TransactionId};
use crate::money::Money;
use crate::plan::{CalendarMonth, PlanTier};

/// What became of one date of a bill or a one-off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OccurrenceBill {
    pub state: BillState,
    /// Whether its amount is only about what will be paid, so that one payment pays it whole.
    pub approximate: bool,
    /// What its payments paid. It may be more than the occurrence's `amount`.
    pub paid: Money,
    /// What is left to pay: 0 once it is paid or skipped.
    pub left: Money,
    /// How much of `left` still counts as needed, less what covers took of it: 0 for an open bill
    /// that is no longer held.
    pub held: Money,
    /// Each payment that paid some of it.
    pub paid_with: Vec<OccurrencePaidWith>,
}

/// A payment, and how much of one bill it paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct OccurrencePaidWith {
    pub transaction: TransactionId,
    pub posted_on: Date,
    /// What it paid of this bill, a positive amount: the rest of it may have paid another.
    pub amount: Money,
}

/// What the open dates of one item come to, in one currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UnpaidBills {
    /// What is left to pay of them.
    pub left: Money,
    /// How much of `left` still counts as needed, less what covers took of it.
    pub held: Money,
    /// How much of `left` is of dates too old to be held, so it no longer counts as needed.
    pub no_longer_held: Money,
}

/// The payments that may be an item's open bills', though coffer linked none of them. `listBills`
/// says why it didn't.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UnpaidBillCandidates {
    /// The 5 closest in amount, the closest first.
    pub shown: Vec<TransactionId>,
    /// How many others may be their own, or are filed in their category at another amount.
    pub others: u32,
}

/// One item's bills dated before the first day its bills count as owed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ItemBeforeHistory {
    pub item: LineSource,
    /// The first day from which its bills count as owed.
    pub owed_from: Date,
    pub occurrences: u32,
    pub amount: Money,
}

/// Money kept for the bills that one item had in one month, beside what the buckets have left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct KeptForBills {
    pub item: PlannedItemId,
    pub name: String,
    pub tier: PlanTier,
    pub category: CategoryId,
    /// The month the bills are dated in.
    pub bills_of: CalendarMonth,
    pub amount: Money,
}
