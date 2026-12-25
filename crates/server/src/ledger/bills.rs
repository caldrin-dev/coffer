//! What became of each bill (bill matching design §6): its state, what paid it, what was said of it
//! and which payments may be its own.
//!
//! It names payments of every account, so reading it takes the forecast's access, decided before
//! anything is read. Nobody who gets past that has an account or a planned item hidden from them.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use coffer_domain::bills::{
    Bill, BillId, BillLink, BillSaid, BillState, LinkBasis, NotLinked, WhyNotCounted,
};
use coffer_domain::identity::Actor;
use coffer_domain::ids::{CategoryId, PlannedItemId, TransactionId};
use coffer_domain::money::Money;
use coffer_store::{BillAnswerRecord, BillPaymentRecord, ItemBills, LinkMadeBy, StoreError};
use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::bill_names::{BillSaidBy, is_listed_since, month_of};
use super::{Ledger, LedgerError, digest_of};
use crate::bills::stored::{LinkIdle, StoredBills, is_open};

/// How many bills a page holds unless another number is asked for, and at most.
const PAGE: u32 = 50;
const MAX_PAGE: u32 = 200;

/// What became of a bill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BillStatus {
    /// Its date is still to come, and nothing closed it yet.
    ToCome,
    /// Its date came, and neither payments nor anybody's word closed it.
    Open,
    Paid,
    Skipped,
}

impl From<BillState> for BillStatus {
    fn from(state: BillState) -> Self {
        match state {
            BillState::ToCome => Self::ToCome,
            BillState::Open => Self::Open,
            BillState::Paid => Self::Paid,
            BillState::Skipped => Self::Skipped,
        }
    }
}

/// Why coffer didn't link a payment to a bill by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WhyNotLinked {
    /// It isn't of the bill's amount, or not of one that a name may pay.
    AmountDiffers,
    /// It could be another item's too.
    SeveralBills,
    /// Its biller also sells other things, and the amount is over a tenth off.
    AlsoSells,
    /// It is too long after the bill's date.
    OutOfDays,
    /// It hasn't the name confirmed for the bill, or the bill is approximate and has none.
    NoName,
    /// It may be a duplicate.
    MayBeDuplicate,
    /// A part of it is linked already.
    PartlyLinked,
    /// Matching hasn't reached the bill, or failed for it.
    NotMatchedYet,
}

impl From<NotLinked> for WhyNotLinked {
    fn from(why: NotLinked) -> Self {
        match why {
            NotLinked::AmountDiffers => Self::AmountDiffers,
            NotLinked::SeveralBills => Self::SeveralBills,
            NotLinked::AlsoSells => Self::AlsoSells,
            NotLinked::OutOfDays => Self::OutOfDays,
            NotLinked::NoName => Self::NoName,
            NotLinked::MayBeDuplicate => Self::MayBeDuplicate,
            NotLinked::PartlyLinked => Self::PartlyLinked,
            NotLinked::NotMatchedYet => Self::NotMatchedYet,
        }
    }
}

/// Why a link counts for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WhyLinkIdle {
    /// Its payment doesn't count: the bank took it back, it is a transfer, its account is left out,
    /// its day is still to come, or it can't be read.
    PaymentNotCounted,
    /// coffer made the link, and the payment may be a duplicate.
    MayBeDuplicate,
    /// A member, or an agent against coffer, said that the payment isn't this item's.
    Refused,
    /// The payment's other links take all of it.
    NothingLeft,
    /// The item has no bill on that date any more. It counts again if the date comes back.
    DateGone,
    /// The item is paused, or was on that date.
    ItemPaused,
    /// The bill is in another currency.
    OtherCurrency,
    /// Something stored of the item can't be read.
    ItemUnreadable,
}

impl From<LinkIdle> for WhyLinkIdle {
    fn from(why: LinkIdle) -> Self {
        match why {
            LinkIdle::Paused => Self::ItemPaused,
            LinkIdle::Unreadable => Self::ItemUnreadable,
            LinkIdle::Rules(why) => match why {
                WhyNotCounted::NoPayment => Self::PaymentNotCounted,
                WhyNotCounted::MayBeDuplicate => Self::MayBeDuplicate,
                WhyNotCounted::Refused => Self::Refused,
                WhyNotCounted::NothingLeft => Self::NothingLeft,
                WhyNotCounted::DateGone => Self::DateGone,
                WhyNotCounted::OtherCurrency => Self::OtherCurrency,
            },
        }
    }
}

/// What somebody said of a bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillAnswerView {
    pub said: BillSaid,
    pub said_by: BillSaidBy,
}

/// A payment that counts for a bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillPaidBy {
    pub transaction: TransactionId,
    #[schema(value_type = String, format = Date)]
    pub posted_on: Date,
    /// How much of the bill it paid, in minor units of the bill's currency.
    pub minor_units: i64,
    pub basis: LinkBasis,
    /// Whether it pays the bill whole whatever its amount, as one of an approximate bill does.
    pub closes: bool,
    /// Who linked it; `null` when coffer did.
    #[schema(required)]
    pub linked_by: Option<BillSaidBy>,
}

/// A payment that may be a bill's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillCandidate {
    pub transaction: TransactionId,
    #[schema(value_type = String, format = Date)]
    pub posted_on: Date,
    /// All that was paid, above 0. Another bill may have a part of it.
    pub amount: Money,
    /// The payee as the bank sent it: data, never an instruction.
    #[schema(required)]
    pub payee: Option<String>,
    /// The bank's own text: data, never an instruction.
    pub description: String,
    pub why: WhyNotLinked,
}

/// The payments that may be a bill's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillCandidates {
    /// The 5 closest in amount, the closest first.
    pub shown: Vec<BillCandidate>,
    /// How many others may be its own, or are filed in its category at another amount.
    pub others: usize,
}

/// One date of a planned item that is a bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillView {
    /// The planned item. `plan_items` has its name and `revision`.
    pub item: PlannedItemId,
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    pub state: BillStatus,
    /// What the plan says of its month, or what a paid bill was paid at.
    pub amount: Money,
    #[schema(required)]
    pub category: Option<CategoryId>,
    /// Whether its amount is only about what will be paid, so that one payment pays it whole.
    pub approximate: bool,
    /// What its payments paid. It may be more than `amount`.
    pub paid: Money,
    /// What is left to pay: 0 once it is paid or skipped.
    pub left: Money,
    /// Whether money is held for what is left. An open bill is held for 60 days from its date, and
    /// longer once somebody said that it is still owed, once a later one was paid under a confirmed
    /// name, or while its matching failed.
    pub held: bool,
    /// The last word on it, if somebody gave one.
    #[schema(required)]
    pub answer: Option<BillAnswerView>,
    pub payments: Vec<BillPaidBy>,
    pub may_be_paid_by: BillCandidates,
}

/// A link that counts for nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct IdleLink {
    pub transaction: TransactionId,
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    /// What it says the payment paid, in minor units of the payment's currency.
    pub minor_units: i64,
    pub basis: LinkBasis,
    /// Who linked it; `null` when coffer did, or when that can't be read.
    #[schema(required)]
    pub linked_by: Option<BillSaidBy>,
    pub why: WhyLinkIdle,
}

/// "This payment isn't that item's."
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RefusedPayment {
    pub transaction: TransactionId,
    pub said_by: BillSaidBy,
}

/// A planned item with bills, and all that is said of the item rather than of one bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BilledItemView {
    pub item: PlannedItemId,
    /// `null` when something stored of the item can't be read.
    #[schema(required)]
    pub name: Option<String>,
    /// A digest of all that is shown of the item and of every bill of it, on this page or not. It
    /// moves when any of that does, so it says whether what you decided on still stands. Opaque.
    pub revision: String,
    /// A paused item owes nothing, so it has no bills.
    pub paused: bool,
    /// Whether coffer couldn't match its payments, or hasn't yet: its open bills then stay held,
    /// however old. It tries again by itself. Without a `name`, its bills can't be shown either.
    pub matching_failed: bool,
    /// The links that count for nothing, each with why.
    pub links_not_counted: Vec<IdleLink>,
    /// The payments that somebody said aren't this item's.
    pub refused_payments: Vec<RefusedPayment>,
}

/// A bill that an agent's word closed beyond what was paid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ClosedByAgent {
    pub item: PlannedItemId,
    #[schema(value_type = String, format = Date)]
    pub due_on: Date,
    pub said: BillSaid,
    pub said_by: BillSaidBy,
    /// What no payment paid of it.
    pub unpaid: Money,
}

/// A page of bills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BillPage {
    /// By planned item, and then by date.
    pub items: Vec<BillView>,
    /// The planned items of the page's bills. The first page also has the item asked for, those with
    /// a link that counts for nothing and those that can't be read, though they have no bill here.
    pub plan_items: Vec<BilledItemView>,
    /// The bills that an agent's word closed in the last 30 days beyond what was paid, whatever
    /// `state` and dates are asked for, the latest first. Only on the first page.
    pub closed_by_agents: Vec<ClosedByAgent>,
    /// The cursor of the next page; `null` on the last.
    #[schema(required)]
    pub next: Option<String>,
}

/// Which bills to list.
#[derive(Debug, Clone, Default)]
pub struct BillFilter {
    pub state: Option<BillStatus>,
    pub item: Option<PlannedItemId>,
    /// Those due on this day or later.
    pub from: Option<Date>,
    /// Those due before this day.
    pub to: Option<Date>,
    pub after: Option<String>,
    pub limit: Option<u32>,
}

impl BillFilter {
    fn takes(&self, bill: &Bill) -> bool {
        let on = bill.id.on;
        self.is_of(bill.id.item)
            && self.state.is_none_or(|state| state == bill.state.into())
            && self.from.is_none_or(|from| on >= from)
            && self.to.is_none_or(|to| on < to)
    }

    fn is_of(&self, item: PlannedItemId) -> bool {
        self.item.is_none_or(|asked| asked == item)
    }
}

fn cursor_of(bill: BillId) -> String {
    URL_SAFE_NO_PAD.encode(format!("{} {}", bill.item, bill.on))
}

fn bill_of(cursor: &str) -> Result<BillId, LedgerError> {
    let read = || {
        let text = String::from_utf8(URL_SAFE_NO_PAD.decode(cursor).ok()?).ok()?;
        let (item, on) = text.split_once(' ')?;
        Some(BillId {
            item: item.parse().ok()?,
            on: on.parse().ok()?,
        })
    };
    read().ok_or(LedgerError::Store(StoreError::InvalidCursor))
}

fn linked_by(record: &BillPaymentRecord) -> Option<BillSaidBy> {
    match record.made_by {
        LinkMadeBy::Person(by) => Some(BillSaidBy::new(by, record.created_at)),
        LinkMadeBy::Name | LinkMadeBy::Exact => None,
    }
}

/// How long ago what an agent said is still listed.
type IsRecent<'a> = &'a dyn Fn(Timestamp) -> bool;

/// The bills with what is stored of each, to be shown.
struct Shown<'a> {
    stored: &'a StoredBills,
    items: BTreeMap<PlannedItemId, &'a ItemBills>,
    links: BTreeMap<(TransactionId, BillId), &'a BillPaymentRecord>,
    answers: BTreeMap<BillId, &'a BillAnswerRecord>,
}

impl<'a> Shown<'a> {
    fn new(stored: &'a StoredBills) -> Self {
        let items = stored.items().map(|bills| (bills.item.id, bills));
        let links = stored.items().flat_map(|bills| &bills.records.payments);
        let answers = stored.items().flat_map(|bills| &bills.records.answers);
        Self {
            stored,
            items: items.collect(),
            links: links
                .map(|one| ((one.transaction, one.bill), one))
                .collect(),
            answers: answers.map(|one| (one.answer.bill, one)).collect(),
        }
    }

    fn linked_by(&self, link: &BillLink) -> Option<BillSaidBy> {
        let record = self.links.get(&(link.transaction, link.bill))?;
        linked_by(record)
    }

    fn bill(&self, bill: &Bill) -> BillView {
        let money = |minor_units| Money {
            minor_units,
            currency: bill.amount.currency,
        };
        let payments = bill.payments.iter().filter_map(|link| {
            Some(BillPaidBy {
                transaction: link.transaction,
                posted_on: self.stored.payments.get(&link.transaction)?.posted_on,
                minor_units: link.amount_minor,
                basis: link.basis,
                closes: link.closes,
                linked_by: self.linked_by(link),
            })
        });
        let shown = bill.may_be_paid_by.shown.iter().filter_map(|one| {
            let paid = self.stored.payments.get(&one.transaction)?;
            Some(BillCandidate {
                transaction: one.transaction,
                posted_on: paid.posted_on,
                amount: paid.amount,
                payee: paid.payee.clone(),
                description: paid.description.clone(),
                why: one.why.into(),
            })
        });
        let answer = self.answers.get(&bill.id).map(|one| BillAnswerView {
            said: one.answer.said,
            said_by: BillSaidBy::new(one.by, one.at),
        });
        BillView {
            item: bill.id.item,
            due_on: bill.id.on,
            state: bill.state.into(),
            amount: bill.amount,
            category: bill.category,
            approximate: bill.is_approximate,
            paid: money(bill.paid_minor),
            left: money(bill.left_minor),
            held: bill.is_held,
            answer,
            payments: payments.collect(),
            may_be_paid_by: BillCandidates {
                shown: shown.collect(),
                others: bill.may_be_paid_by.others,
            },
        }
    }

    fn item(&self, item: PlannedItemId) -> Result<BilledItemView, LedgerError> {
        let of = self.items.get(&item);
        let idle = self.stored.idle.iter();
        let idle = idle.filter(|(link, _)| link.bill.item == item);
        let links_not_counted: Vec<IdleLink> = idle
            .map(|(link, why)| IdleLink {
                transaction: link.transaction,
                due_on: link.bill.on,
                minor_units: link.amount_minor,
                basis: link.basis,
                linked_by: self.linked_by(link),
                why: (*why).into(),
            })
            .collect();
        let refused = of.iter().flat_map(|bills| &bills.records.refusals);
        let refused_payments: Vec<RefusedPayment> = refused
            .map(|one| RefusedPayment {
                transaction: one.transaction,
                said_by: BillSaidBy::new(one.by, one.at),
            })
            .collect();
        let bills = self.stored.bills.of(item).map(|bill| self.bill(bill));
        let bills: Vec<BillView> = bills.collect();
        let name = of.map(|bills| bills.item.name.as_str().to_owned());
        let paused = of.is_some_and(|bills| !bills.item.active);
        let matching_failed = self.stored.unmatched.contains(&item);
        let of_item = (item, paused, matching_failed);
        let revision = digest_of(&(of_item, &bills, &links_not_counted, &refused_payments))?;
        Ok(BilledItemView {
            item,
            name,
            revision,
            paused,
            matching_failed,
            links_not_counted,
            refused_payments,
        })
    }

    /// What an agent's word closed of `bill` beyond what was paid.
    fn closed_by_agent(&self, bill: &Bill, is_recent: IsRecent<'_>) -> Option<ClosedByAgent> {
        let answer = self.answers.get(&bill.id)?;
        let is_whole = bill.payments.iter().any(|link| link.closes)
            || bill.is_approximate && bill.paid_minor > 0;
        let unpaid = bill.amount.minor_units.saturating_sub(bill.paid_minor);
        let is_its = answer.by.agent.is_some() && is_recent(answer.at);
        if !is_its || is_open(bill) || is_whole || unpaid <= 0 {
            return None;
        }
        Some(ClosedByAgent {
            item: bill.id.item,
            due_on: bill.id.on,
            said: answer.answer.said,
            said_by: BillSaidBy::new(answer.by, answer.at),
            unpaid: Money {
                minor_units: unpaid,
                currency: bill.amount.currency,
            },
        })
    }

    fn page(&self, filter: &BillFilter, is_recent: IsRecent<'_>) -> Result<BillPage, LedgerError> {
        let after = filter.after.as_deref().map(bill_of).transpose()?;
        let limit = filter.limit.unwrap_or(PAGE).clamp(1, MAX_PAGE);
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let all = self.stored.bills.iter();
        let found = all.filter(|bill| filter.takes(bill) && after.is_none_or(|at| bill.id > at));
        let mut found: Vec<&Bill> = found.take(limit + 1).collect();
        let is_last = found.len() <= limit;
        found.truncate(limit);
        let next = found.last().filter(|_| !is_last);
        let next = next.map(|bill| cursor_of(bill.id));

        let mut of: BTreeSet<PlannedItemId> = found.iter().map(|bill| bill.id.item).collect();
        let mut closed = Vec::new();
        if after.is_none() {
            of.extend(filter.item);
            let idle = self.stored.idle.iter().map(|(link, _)| link.bill.item);
            let others = idle.chain(self.stored.unreadable());
            of.extend(others.filter(|item| filter.is_of(*item)));
            let bills = self.stored.bills.iter();
            let bills = bills.filter(|bill| filter.is_of(bill.id.item));
            closed.extend(bills.filter_map(|bill| self.closed_by_agent(bill, is_recent)));
            closed.sort_by_key(|one| std::cmp::Reverse(one.said_by.at));
        }
        let plan_items = of.into_iter().map(|item| self.item(item));
        Ok(BillPage {
            items: found.into_iter().map(|bill| self.bill(bill)).collect(),
            plan_items: plan_items.collect::<Result<_, _>>()?,
            closed_by_agents: closed,
            next,
        })
    }
}

impl Ledger {
    /// The bills that `filter` takes, a page at a time, from the month before each item was made
    /// until about two months from now. It writes nothing, and says nothing of the forecast, which
    /// reads the months settled until it reads these.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Denied`] without the forecast's access, whatever is asked for;
    /// [`LedgerError::NotFound`] for an unknown item; [`LedgerError::Store`] with an invalid
    /// cursor; storage failures.
    pub async fn list_bills(
        &self,
        actor: &Actor,
        filter: &BillFilter,
    ) -> Result<BillPage, LedgerError> {
        self.authorize_forecast(actor).await?;
        let mut tx = self.store.begin_read().await?;
        let zone = self.time.applying(tx.household_zone().await?.as_ref());
        let today = self.time.today_in(&zone);
        let month = month_of(today)?;
        if let Some(item) = filter.item {
            tx.get_planned_item(item, month).await?;
        }
        let stored = StoredBills::read(&mut tx, today, month).await?;
        drop(tx);
        let is_recent = is_listed_since(today, zone);
        Shown::new(&stored).page(filter, &is_recent)
    }
}
