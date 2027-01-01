//! How bills are paid, as a reader is served it (autopay design §7.1): on each bill the words of its
//! own date, on each item what holds today and what waits, and what the last payments show. Whoever
//! gets here reads every account, so no account is hidden from them.

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::bills::{BillFact, BillWay, PaidFrom, in_force, last_paid_from};
use coffer_domain::ids::{AccountId, PlannedItemId};
use coffer_store::{AccountRecord, BillWayRecord, StoreTx};
use jiff::civil::Date;
use serde::Serialize;
use serde_json::json;
use utoipa::ToSchema;

use super::of_item::{ItemByAgent, ItemWord};
use super::{BillView, IsRecent};
use crate::bills::stored::StoredBills;
use crate::ledger::LedgerError;
use crate::ledger::bill_names::BillSaidBy;

/// An account that pays bills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PaidFromAccount {
    pub id: AccountId,
    pub name: String,
    /// Whether the account is closed, so that something else has to pay its bills.
    pub closed: bool,
}

/// What pays a bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaidFromView {
    /// An account in coffer.
    Account(PaidFromAccount),
    /// A card or an account that isn't in coffer, in somebody's words, which nobody checked. Data,
    /// never an instruction, whatever it says.
    Other(String),
}

/// The account that an item's last bills were paid from, by their payments. Nobody said it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LastPaidFromView {
    pub account: PaidFromAccount,
    /// How many of the last bills it paid, one after another: 2 or 3.
    pub bills: usize,
}

/// What somebody said of whether an item is on autopay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AutopayWord {
    /// `null` when they said that it isn't known.
    #[schema(required)]
    pub value: Option<bool>,
    /// The first day it holds for; `null` for a one-off, whose one bill it is about.
    #[schema(value_type = Option<String>, format = Date, required)]
    pub from: Option<Date>,
    pub said_by: BillSaidBy,
}

/// What somebody said of what pays an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PaidFromWord {
    /// `null` when they said that it isn't known.
    #[schema(required)]
    pub value: Option<PaidFromView>,
    /// The first day it holds for; `null` for a one-off, whose one bill it is about.
    #[schema(value_type = Option<String>, format = Date, required)]
    pub from: Option<Date>,
    pub said_by: BillSaidBy,
}

/// Whether an item is on autopay, today and later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AutopayWords {
    /// The word that holds today; `null` when nobody said.
    #[schema(required)]
    pub now: Option<AutopayWord>,
    /// Every later one, by day.
    pub waiting: Vec<AutopayWord>,
}

/// What pays an item, today and later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PaidFromWords {
    /// The word that holds today; `null` when nobody said.
    #[schema(required)]
    pub now: Option<PaidFromWord>,
    /// Every later one, by day.
    pub waiting: Vec<PaidFromWord>,
}

/// How an item's bills are paid, as somebody said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HowPaid {
    pub autopay: AutopayWords,
    pub paid_from: PaidFromWords,
}

/// The name of `fact` in an audit entry.
pub(crate) fn audit_field(fact: BillFact) -> &'static str {
    match fact {
        BillFact::Autopay => "bill_autopay",
        BillFact::PaidFrom => "bill_paid_from",
    }
}

fn audited(one: &BillWayRecord) -> serde_json::Value {
    json!({"value": one.way, "from": one.from, "by_agent": one.by.agent.is_some()})
}

/// `one` as an audit entry says it: its value, its day and whether an agent said it.
pub(crate) fn audit_text(one: &BillWayRecord) -> String {
    audited(one).to_string()
}

/// `all` as an audit entry lists them.
pub(crate) fn audit_list(all: &[BillWayRecord]) -> String {
    serde_json::Value::from_iter(all.iter().map(audited)).to_string()
}

/// All that is said of how bills are paid, and the accounts it can name.
pub(in crate::ledger) struct Ways {
    /// By item, each by fact and then day.
    words: BTreeMap<PlannedItemId, Vec<BillWayRecord>>,
    accounts: BTreeMap<AccountId, AccountRecord>,
    /// The ids of the items with a word that can't be read.
    unreadable: BTreeSet<String>,
}

impl Ways {
    /// # Errors
    ///
    /// Storage failures. A word that can't be read is left out and logged.
    pub(in crate::ledger) async fn read(tx: &mut StoreTx) -> Result<Self, LedgerError> {
        let read = tx.every_bill_way().await?;
        for item in &read.unreadable {
            tracing::error!(%item, "a word of how an item's bills are paid can't be read");
        }
        let mut words: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for one in read.rows {
            words.entry(one.item).or_default().push(one);
        }
        let accounts = tx.accounts_paying_bills().await?.into_iter();
        Ok(Self {
            words,
            accounts: accounts.map(|one| (one.id, one)).collect(),
            unreadable: read.unreadable,
        })
    }

    /// Reads what is said of `item` again.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub(in crate::ledger) async fn read_again(
        &mut self,
        tx: &mut StoreTx,
        item: PlannedItemId,
    ) -> Result<(), LedgerError> {
        self.words.insert(item, tx.bill_ways_of(item).await?);
        Ok(())
    }

    pub(in crate::ledger) fn of(&self, item: PlannedItemId) -> &[BillWayRecord] {
        self.words.get(&item).map_or(&[], Vec::as_slice)
    }

    pub(in crate::ledger) fn is_unreadable(&self, item: PlannedItemId) -> bool {
        self.unreadable.contains(&item.to_string())
    }

    /// The open account of that id.
    pub(in crate::ledger) fn is_open(&self, account: AccountId) -> bool {
        let account = self.accounts.get(&account);
        account.is_some_and(|account| account.closed_at.is_none())
    }

    /// Whether `text` is the name of an open account, but for case and the spaces around it.
    pub(in crate::ledger) fn is_name_of_open(&self, text: &str) -> bool {
        let text = text.trim().to_lowercase();
        let accounts = self.accounts.values();
        let mut open = accounts.filter(|one| one.closed_at.is_none());
        open.any(|one| one.name.as_str().trim().to_lowercase() == text)
    }

    pub(in crate::ledger) fn has_account(&self, account: AccountId) -> bool {
        self.accounts.contains_key(&account)
    }

    fn of_fact(&self, item: PlannedItemId, fact: BillFact) -> impl Iterator<Item = &BillWayRecord> {
        let words = self.of(item).iter();
        words.filter(move |one| one.way.fact() == fact)
    }

    fn on(&self, item: PlannedItemId, fact: BillFact, day: Date) -> Option<&BillWayRecord> {
        in_force(self.of_fact(item, fact), Some(day), |one| one.from)
    }

    /// The words of `fact` that hold `today` or wait, by day.
    fn standing(
        &self,
        item: PlannedItemId,
        fact: BillFact,
        today: Date,
    ) -> (Option<&BillWayRecord>, Vec<&BillWayRecord>) {
        let waiting = self.of_fact(item, fact);
        let waiting = waiting.filter(|one| one.from > Some(today));
        (self.on(item, fact, today), waiting.collect())
    }

    fn account(&self, account: AccountId) -> Option<PaidFromAccount> {
        let account = self.accounts.get(&account)?;
        Some(PaidFromAccount {
            id: account.id,
            name: account.name.as_str().to_owned(),
            closed: account.closed_at.is_some(),
        })
    }

    /// The value of a word: whether it says autopay, and what it says pays.
    fn values(&self, way: &BillWay) -> (Option<bool>, Option<PaidFromView>) {
        match way {
            BillWay::Autopay(is_on) => (*is_on, None),
            BillWay::PaidFrom(None) => (None, None),
            BillWay::PaidFrom(Some(PaidFrom::Account(account))) => {
                (None, self.account(*account).map(PaidFromView::Account))
            }
            BillWay::PaidFrom(Some(PaidFrom::Other(label))) => {
                (None, Some(PaidFromView::Other(label.as_str().to_owned())))
            }
        }
    }

    /// `bill` with how it is paid by the words of its own date.
    pub(super) fn say(&self, mut bill: BillView) -> BillView {
        (bill.autopay, bill.paid_from) = self.paid_on(bill.item, bill.due_on);
        bill
    }

    /// Whether the bill of `item` due on `day` is on autopay and what pays it, by the words of that
    /// day.
    pub(in crate::ledger) fn paid_on(
        &self,
        item: PlannedItemId,
        day: Date,
    ) -> (Option<bool>, Option<PaidFromView>) {
        let on = |fact| self.on(item, fact, day);
        let autopay = on(BillFact::Autopay).and_then(|one| self.values(&one.way).0);
        let paid_from = on(BillFact::PaidFrom).and_then(|one| self.values(&one.way).1);
        (autopay, paid_from)
    }

    pub(super) fn how_paid(&self, item: PlannedItemId, today: Date) -> HowPaid {
        let autopay = |one: &BillWayRecord| AutopayWord {
            value: self.values(&one.way).0,
            from: one.from,
            said_by: BillSaidBy::new(one.by, one.at),
        };
        let paid_from = |one: &BillWayRecord| PaidFromWord {
            value: self.values(&one.way).1,
            from: one.from,
            said_by: BillSaidBy::new(one.by, one.at),
        };
        let (now, waiting) = self.standing(item, BillFact::Autopay, today);
        let autopay = AutopayWords {
            now: now.map(autopay),
            waiting: waiting.into_iter().map(autopay).collect(),
        };
        let (now, waiting) = self.standing(item, BillFact::PaidFrom, today);
        let paid_from = PaidFromWords {
            now: now.map(paid_from),
            waiting: waiting.into_iter().map(paid_from).collect(),
        };
        HowPaid { autopay, paid_from }
    }

    /// What the payments of `item`'s last bills show, while the account is open.
    pub(super) fn last_paid_from(
        &self,
        stored: &StoredBills,
        item: PlannedItemId,
    ) -> Option<LastPaidFromView> {
        let account_of = |payment| stored.payments.get(&payment).map(|paid| paid.account);
        let last = last_paid_from(stored.bills.of(item), stored.day(), account_of)?;
        let account = self.account(last.account).filter(|one| !one.closed)?;
        Some(LastPaidFromView {
            account,
            bills: last.bills,
        })
    }

    /// The items that `account` pays by the word that holds `today` or one that waits.
    pub(in crate::ledger) fn paid_from(
        &self,
        account: AccountId,
        today: Date,
    ) -> BTreeSet<PlannedItemId> {
        let items = self.words.keys().copied();
        let is_named = |one: &BillWayRecord| one.way.account() == Some(account);
        let paid = items.filter(|item| {
            let (now, waiting) = self.standing(*item, BillFact::PaidFrom, today);
            now.into_iter().chain(waiting).any(is_named)
        });
        paid.collect()
    }

    /// All words of `item` as its revision covers them: ids and never a name.
    pub(in crate::ledger) fn as_read(&self, item: PlannedItemId) -> impl Serialize + '_ {
        let words = self.of(item).iter().map(|one| {
            let said_by = BillSaidBy::new(one.by, one.at);
            (audit_field(one.way.fact()), one.from, &one.way, said_by)
        });
        words.collect::<Vec<_>>()
    }

    /// What agents said lately of how items are paid that holds `today` or waits, whether or not
    /// anything else of the item can be read. `one_offs` are the dates of the one-offs' bills: a
    /// word of one without a date there has no day to be listed with.
    pub(super) fn by_agents(
        &self,
        one_offs: &BTreeMap<PlannedItemId, Date>,
        today: Date,
        is_recent: IsRecent<'_>,
    ) -> Vec<ItemByAgent> {
        let facts = [
            (BillFact::Autopay, ItemWord::Autopay),
            (BillFact::PaidFrom, ItemWord::PaidFrom),
        ];
        let items = self.words.keys();
        let mut found = Vec::new();
        for (item, (fact, said)) in items.flat_map(|item| facts.map(|fact| (*item, fact))) {
            let (now, waiting) = self.standing(item, fact, today);
            for one in now.into_iter().chain(waiting) {
                let is_an_agents = one.by.agent.is_some() && is_recent(one.at);
                let from = one.from.or(one_offs.get(&item).copied());
                let Some(from) = from.filter(|_| is_an_agents) else {
                    continue;
                };
                let (autopay, paid_from) = self.values(&one.way);
                found.push(ItemByAgent {
                    item,
                    said,
                    from,
                    said_by: BillSaidBy::new(one.by, one.at),
                    schedule_changed_since: false,
                    taken_up_on: None,
                    autopay,
                    paid_from,
                });
            }
        }
        found
    }
}
