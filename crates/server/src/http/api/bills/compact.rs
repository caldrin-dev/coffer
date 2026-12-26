//! `view=compact` of the bills: what whoever says what became of them needs, for an agent, which
//! pays for every character it reads. As the short view of transactions, it says that it is one
//! and what it leaves out.

use coffer_domain::bills::LinkBasis;
use coffer_domain::ids::{AccountId, PlannedItemId, TransactionId};
use coffer_domain::money::Money;
use jiff::civil::Date;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa::openapi::schema::Object;

use crate::http::api::transactions::compact::{
    AnswerView, InFull, Viewed, always_compact, view_schema,
};
use crate::ledger::bills::{
    AutopayWords, BillAnswerView, BillCandidates, BillPage, BillPaidBy, BillStatus, BillView,
    BilledItemView, ClosedByAgents, HowPaid, IdleLinks, ItemEnded, ItemPaidOutside, ItemsByAgents,
    LastPaidFromView, LoweredByAgents, PaidFromView, PaidFromWords, RefusedPayments,
};

/// What a compact page leaves out, and how to get it.
const LEFT_OUT: &str = "Each bill also has its `category`, and each of its `payments` `linked_by` \
    and `closes`: list again with `view` set to `full` for them. A bill without `autopay` or \
    `paid_from` is one of which nobody knows that, never no; an item without `how_paid` is one of \
    which nobody said, and without `last_paid_from` one whose payments don't show it. Everything \
    else that isn't here is false, null, 0 or empty: `approximate`, `paid`, `left`, `held`, \
    `answer`, `payments` and `may_be_paid_by` of a bill, `paused`, `matching_failed`, \
    `links_not_counted`, `refused_payments`, `ended` and `paid_outside` of a planned item, and on \
    the first page `closed_by_agents`, `items_by_agents` and `lowered_by_agents`, which no later \
    page has.";

/// The listing's `view`.
pub(super) fn page_view() -> Object {
    view_schema(
        "full",
        "`full` answers all of each bill, and `compact` what saying what became of it needs, \
         about half as long: `left_out` says what is missing and how to get it.",
    )
}

/// `amount`, unless it is 0.
fn above_nothing(amount: Money) -> Option<Money> {
    (amount.minor_units != 0).then_some(amount)
}

/// A payment that counts for a bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CompactBillPaidBy {
    pub transaction: TransactionId,
    #[schema(value_type = String, format = Date)]
    pub posted_on: Date,
    /// The account the money really left, whatever `paid_from` says.
    pub account: AccountId,
    /// How much of the bill it paid, in minor units of the bill's currency.
    pub minor_units: i64,
    /// `member` or `agent` when one of them linked it, else why coffer did.
    pub basis: LinkBasis,
}

impl From<BillPaidBy> for CompactBillPaidBy {
    fn from(paid: BillPaidBy) -> Self {
        let BillPaidBy {
            transaction,
            account,
            posted_on,
            minor_units,
            basis,
            closes: _,
            linked_by: _,
        } = paid;
        Self {
            transaction,
            posted_on,
            account,
            minor_units,
            basis,
        }
    }
}

/// A bill without what is false, `null`, 0 or empty, but for `autopay`, whose `false` is an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CompactBill {
    /// The planned item. `plan_items` has its name and `revision`.
    pub item: PlannedItemId,
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    pub state: BillStatus,
    /// What the plan says of its month, or what a paid bill was paid at.
    pub amount: Money,
    /// Its amount is only about what will be paid, so that one payment pays it whole.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub approximate: bool,
    /// What its payments paid. It may be more than `amount`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid: Option<Money>,
    /// What is left to pay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<Money>,
    /// Money is held for what is left.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub held: bool,
    /// The last word on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<BillAnswerView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub payments: Vec<CompactBillPaidBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub may_be_paid_by: Option<BillCandidates>,
    /// Whether it is taken without anybody doing anything. Not here: nobody knows, never no.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autopay: Option<bool>,
    /// What pays it, as somebody said. Not here: nobody knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid_from: Option<PaidFromView>,
}

impl From<BillView> for CompactBill {
    /// Names every field, so that a new one is either kept or added to [`LEFT_OUT`].
    fn from(bill: BillView) -> Self {
        let BillView {
            item,
            due_on,
            state,
            amount,
            category: _,
            approximate,
            paid,
            left,
            held,
            answer,
            payments,
            may_be_paid_by,
            autopay,
            paid_from,
        } = bill;
        let has_some = !may_be_paid_by.shown.is_empty() || may_be_paid_by.others > 0;
        Self {
            item,
            due_on,
            state,
            amount,
            approximate,
            paid: above_nothing(paid),
            left: above_nothing(left),
            held,
            answer,
            payments: payments.into_iter().map(Into::into).collect(),
            may_be_paid_by: has_some.then_some(may_be_paid_by),
            autopay,
            paid_from,
        }
    }
}

/// How an item's bills are paid, without what nobody said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CompactHowPaid {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autopay: Option<AutopayWords>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid_from: Option<PaidFromWords>,
}

impl CompactHowPaid {
    /// `None` when nobody said either.
    fn of(how: HowPaid) -> Option<Self> {
        let HowPaid { autopay, paid_from } = how;
        let is_said = autopay.now.is_some() || !autopay.waiting.is_empty();
        let is_card_said = paid_from.now.is_some() || !paid_from.waiting.is_empty();
        (is_said || is_card_said).then(|| Self {
            autopay: is_said.then_some(autopay),
            paid_from: is_card_said.then_some(paid_from),
        })
    }
}

/// A planned item with bills, without what is false, `null` or empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CompactBilledItem {
    pub item: PlannedItemId,
    /// `null` when something stored of the item can't be read.
    #[schema(required)]
    pub name: Option<String>,
    /// The same value as in the full view, to send with what is said of its bills.
    pub revision: String,
    /// A paused item owes nothing, so it has no bills.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub paused: bool,
    /// coffer couldn't match its payments, or hasn't yet. It tries again by itself.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub matching_failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links_not_counted: Option<IdleLinks>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused_payments: Option<RefusedPayments>,
    /// The day it ended on: it has no bill from that day on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<ItemEnded>,
    /// From when it is paid where coffer can't see.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid_outside: Option<ItemPaidOutside>,
    /// What somebody said of how its bills are paid: what holds today, and what waits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub how_paid: Option<CompactHowPaid>,
    /// The account that its last 2 or 3 bills were paid from. Payments show it, and nobody said it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_paid_from: Option<LastPaidFromView>,
}

impl From<BilledItemView> for CompactBilledItem {
    /// Names every field, so that a new one is either kept or added to [`LEFT_OUT`].
    fn from(item: BilledItemView) -> Self {
        let BilledItemView {
            item,
            name,
            revision,
            paused,
            matching_failed,
            links_not_counted: idle,
            refused_payments: refused,
            ended,
            paid_outside,
            how_paid,
            last_paid_from,
        } = item;
        Self {
            how_paid: CompactHowPaid::of(how_paid),
            last_paid_from,
            item,
            name,
            revision,
            paused,
            matching_failed,
            links_not_counted: (!idle.shown.is_empty() || idle.others > 0).then_some(idle),
            refused_payments: (!refused.shown.is_empty() || refused.others > 0).then_some(refused),
            ended,
            paid_outside,
        }
    }
}

/// A page of bills, each without what is false, `null`, 0 or empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CompactBillPage {
    #[schema(schema_with = always_compact)]
    pub view: AnswerView,
    /// What isn't here, and how to get it.
    pub left_out: &'static str,
    /// By planned item, and then by date. It can be empty before the last page.
    pub items: Vec<CompactBill>,
    /// The planned items of the page's bills, and in their place those with no bill to list.
    pub plan_items: Vec<CompactBilledItem>,
    /// The bills that an agent's word closed in the last 30 days beyond what was paid. Only on the
    /// first page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_by_agents: Option<ClosedByAgents>,
    /// The items that an agent said in the last 30 days ended, or are paid where coffer can't see,
    /// and what one said of how an item is paid. Only on the first page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items_by_agents: Option<ItemsByAgents>,
    /// Each time in the last 30 days that an agent left a bill owed for less, by more than payments
    /// paid, until the bill comes to as much again or a member speaks of it. Only on the first page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lowered_by_agents: Option<LoweredByAgents>,
    /// The cursor of the next page; `null` on the last.
    #[schema(required)]
    pub next: Option<String>,
}

/// A page of bills, in the `view` asked for.
pub(super) type ViewedBills = Viewed<BillPage, CompactBillPage>;

/// `page` in `view`.
pub(super) fn viewed(page: BillPage, view: AnswerView) -> ViewedBills {
    if view == AnswerView::Full {
        return Viewed::Full(InFull::of(page));
    }
    let BillPage {
        items,
        plan_items,
        closed_by_agents: closed,
        items_by_agents: said,
        lowered_by_agents: lowered,
        next,
    } = page;
    Viewed::Compact(CompactBillPage {
        view,
        left_out: LEFT_OUT,
        items: items.into_iter().map(Into::into).collect(),
        plan_items: plan_items.into_iter().map(Into::into).collect(),
        closed_by_agents: (!closed.shown.is_empty() || closed.others > 0).then_some(closed),
        items_by_agents: (!said.shown.is_empty() || said.others > 0).then_some(said),
        lowered_by_agents: (!lowered.shown.is_empty() || lowered.others > 0).then_some(lowered),
        next,
    })
}
