//! The orders a purchase paid for, as a caller reads and changes them (order links design §4 and
//! §5). The path of an address coffer doesn't check could hold instructions or a key, so only a
//! person is served it: a token reads the site and the entry's mark, by which it keeps the entry.

use std::collections::HashSet;
use std::fmt;

use coffer_domain::audit::AuditChanges;
use coffer_domain::identity::{Actor, Via};
use coffer_domain::ids::TransactionId;
use coffer_domain::orders::{EntryMark, Link, MAX_ORDERS, Order, SetBy};
use coffer_domain::policy::{AccountLevel, authorize_account};
use coffer_store::{Attribution, SaidBy, StoreTx, StoredOrders, TransactionRecord};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{AttributionView, TransactionView};
use crate::canonical::orders::list_changed;
use crate::http::problem::ProblemCode;
use crate::ledger::unseen::views_in_tx;
use crate::ledger::{Ledger, LedgerError};

/// The most other purchases [`Ledger::others_with_orders`] names.
pub const MAX_OTHERS: usize = 20;

const NEEDS_REVISION: &str = "orders replaces the whole list, and one replaced unread is lost: \
     read the transaction and send its revision as expected_revision";
const PERSON_DECIDED: &str = "a member decided this transaction's orders, and only a member \
     changes them";
const TOO_MANY: &str = "a transaction holds at most 10 orders";
/// Of a mark that is no entry's here. It says the same of one that is another transaction's.
const NOT_HERE: &str = "an order written as `site#id` keeps an address read on this same \
     transaction, and it holds none by that id now: read it again";

/// What can be opened for an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderLink {
    /// The order's own page at a shop coffer knows.
    Order,
    /// The shop's list of purchases, where the order is found by hand.
    History,
    /// Nothing: the number is there to copy.
    None,
    /// An address coffer didn't check: show its `site`, and warn before opening it.
    NotChecked,
}

/// An order a transaction paid for.
#[derive(Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct OrderView {
    /// `site:number`, or an https address coffer didn't check. An agent token reads such an
    /// address as `site#id`, never its path. Sent back in `orders`, any of them keeps the order.
    pub order: String,
    /// The shop's site, or the host of the address.
    pub site: String,
    pub link: OrderLink,
    /// What `link` opens; `null` for `none`, and for an agent token reading `not_checked`.
    #[schema(required)]
    pub url: Option<String>,
    /// What coffer's own pages name an unchecked address by. It is in no answer.
    #[serde(skip)]
    pub mark: Option<EntryMark>,
}

/// Another purchase that holds orders of one, and which: two shipments, or a refund.
#[derive(Debug)]
pub struct OtherWithOrder {
    /// The texts of the orders both hold, `site:number`.
    pub orders: Vec<String>,
    pub transaction: TransactionView,
}

/// The other purchases with the orders of one.
#[derive(Debug, Default)]
pub struct OthersWithOrders {
    /// The latest posted first, at most [`MAX_OTHERS`].
    pub items: Vec<OtherWithOrder>,
    /// Whether there are others still.
    pub more: bool,
}

impl Ledger {
    /// The other purchases the actor can read that hold an order of `transaction` by its number.
    /// An unchecked address finds none. It is for a page, and in no answer or revision: that
    /// another account holds the order could be read there. All of it is read at one moment, with
    /// one access.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub async fn others_with_orders(
        &self,
        actor: &Actor,
        transaction: &TransactionView,
    ) -> Result<OthersWithOrders, LedgerError> {
        let orders = transaction.orders.iter();
        let numbered = orders.filter(|one| one.link != OrderLink::NotChecked);
        let texts: Vec<&str> = numbered.map(|one| one.order.as_str()).collect();
        let mut others = OthersWithOrders::default();
        if texts.is_empty() {
            return Ok(others);
        }
        let access = self.access.resolve(actor).await?;
        let scope = access.scope(AccountLevel::Transactions);
        let limit = u32::try_from(MAX_OTHERS + 1).unwrap_or(u32::MAX);
        let mut read = self.store.begin_read().await?;
        let found = read.purchases_with_orders(&scope, transaction.id, &texts, limit);
        let mut found = found.await?;
        others.more = found.len() > MAX_OTHERS;
        found.truncate(MAX_OTHERS);
        let ids: Vec<TransactionId> = found.iter().map(|(id, _)| *id).collect();
        let mut records = read.transactions_by_id(&ids).await?;
        let mut latest_first = Vec::with_capacity(found.len());
        let mut orders = Vec::with_capacity(found.len());
        for (id, held) in found {
            // Each is there: the ids and the records are of one moment.
            let record = records.remove(&id).ok_or(LedgerError::NotFound)?;
            authorize_account(actor, &access, record.account, AccountLevel::Transactions)?;
            latest_first.push(record);
            orders.push(held);
        }
        let views = views_in_tx(&mut read, &access, &latest_first).await?;
        let items = orders.into_iter().zip(views);
        others.items = items
            .map(|(orders, transaction)| OtherWithOrder {
                orders,
                transaction,
            })
            .collect();
        Ok(others)
    }
}

impl From<String> for SentOrder {
    fn from(text: String) -> Self {
        Self(text)
    }
}

/// Without what a person alone may read, so that no log holds it.
impl fmt::Debug for OrderView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrderView")
            .field("site", &self.site)
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

/// An order as a caller sent it, not judged yet. It may be an address with a key in it, so its
/// `Debug` doesn't say it.
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct SentOrder(String);

impl fmt::Debug for SentOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SentOrder(..)")
    }
}

/// `list` as a person or a token reads it: its orders, each once, and who set it last.
pub(in crate::ledger) fn as_read(
    list: Option<&StoredOrders>,
    is_person: bool,
) -> (Vec<OrderView>, Option<AttributionView>) {
    let Some(list) = list else {
        return (Vec::new(), None);
    };
    let mut seen = HashSet::new();
    let mut orders = Vec::new();
    for entry in &list.entries {
        let Some(order) = entry.order.as_ref().filter(|order| seen.insert(*order)) else {
            continue;
        };
        let (link, url) = match order.link() {
            Link::Order(url) => (OrderLink::Order, Some(url)),
            Link::History(url) => (OrderLink::History, Some(url.to_owned())),
            Link::None => (OrderLink::None, None),
            Link::NotChecked => {
                let url = is_person.then(|| order.stored_text());
                (OrderLink::NotChecked, url)
            }
        };
        orders.push(OrderView {
            order: match entry.row.mark {
                Some(mark) if !is_person => order.token_text(mark),
                // Only an unchecked address has a mark, and each has one.
                None if !is_person && order.is_unchecked_address() => order.site().to_owned(),
                _ => order.stored_text(),
            },
            site: order.site().to_owned(),
            link,
            url,
            mark: entry.row.mark,
        });
    }
    // A token's row in a person's list only repeats what the person said.
    let rows = list.entries.iter().map(|entry| &entry.row);
    let theirs = rows.filter(|row| list.set_by == SetBy::Token || row.decided_by.agent.is_none());
    let decided_by = theirs.max_by_key(|row| row.decided_at).map(|row| {
        AttributionView::new(&Attribution {
            member: Some(row.decided_by.member),
            agent: row.decided_by.agent,
            system: None,
            rule: None,
            at: row.decided_at,
        })
    });
    (orders, decided_by)
}

/// The order `text` is on a transaction that has `list`: one of its own as anybody reads it, or a
/// new one. What was read here is kept whatever the rules say by now, as a person's word isn't
/// theirs to end.
fn order_of(
    index: usize,
    text: &str,
    list: Option<&StoredOrders>,
    own_host: &str,
) -> Result<Order, LedgerError> {
    let entries = list.map_or(&[][..], |list| &list.entries);
    for entry in entries {
        let Some(order) = &entry.order else { continue };
        let marked = entry
            .row
            .mark
            .is_some_and(|mark| order.token_text(mark) == text);
        if marked || order.stored_text() == text {
            return Ok(order.clone());
        }
    }
    if !text.starts_with("https://") && text.contains('#') {
        return Err(LedgerError::Invalid(NOT_HERE));
    }
    Order::parse(text, own_host).map_err(|why| LedgerError::Order { index, why })
}

/// Refuses a list `sent` without the revision it was decided on.
pub(super) fn check_decided_on_a_revision(
    sent: Option<&Vec<SentOrder>>,
    has_revision: bool,
) -> Result<(), LedgerError> {
    if sent.is_some() && !has_revision {
        return Err(LedgerError::Invalid(NEEDS_REVISION));
    }
    Ok(())
}

/// Replaces the orders of `current` with those `sent`, and records it in `changes`. A person's
/// are theirs from then on, the same ones too. A token changes no list a person decided, and one
/// it sends as it is changes nothing.
pub(super) async fn replace_orders(
    tx: &mut StoreTx,
    (actor, now): (&Actor, Timestamp),
    own_host: &str,
    current: &TransactionRecord,
    sent: &[SentOrder],
    changes: AuditChanges,
) -> Result<AuditChanges, LedgerError> {
    let had = if current.orders.is_some() {
        tx.orders_of(&[current.id]).await?.remove(&current.id)
    } else {
        None
    };
    let by = SaidBy {
        member: actor.member,
        agent: match actor.via {
            Via::Session(_) | Via::App(_) => None,
            Via::Agent { token, .. } => Some(token),
        },
    };
    let persons = had.as_ref().is_some_and(|had| had.set_by == SetBy::Person);
    let closed = by.agent.is_some() && persons;
    // Before anything is compared: told a right address from a wrong one, an agent would find a
    // short path by trying. It keeps one by its mark.
    let is_address = |SentOrder(text): &SentOrder| text.starts_with("https://");
    if closed && sent.iter().any(is_address) {
        return Err(LedgerError::Conflict(ProblemCode::Conflict, PERSON_DECIDED));
    }
    let mut orders = Vec::new();
    for (index, SentOrder(text)) in sent.iter().enumerate() {
        let order = order_of(index, text, had.as_ref(), own_host)?;
        if !orders.contains(&order) {
            orders.push(order);
        }
        if orders.len() > MAX_ORDERS {
            return Err(LedgerError::Invalid(TOO_MANY));
        }
    }
    let unchanged = if by.agent.is_some() {
        let same = had.as_ref().map_or_default(StoredOrders::orders)
            == orders.iter().collect::<HashSet<_>>();
        if closed && !same {
            return Err(LedgerError::Conflict(ProblemCode::Conflict, PERSON_DECIDED));
        }
        same
    } else {
        // Theirs already, in this order, with no record left to forget.
        had.as_ref().is_some_and(|had| {
            let mut rows = had.entries.iter().map(|entry| &entry.row);
            let listed = had.entries.iter().filter_map(|entry| entry.order.as_ref());
            rows.all(|row| row.decided_by == by && row.source.is_none()) && listed.eq(&orders)
        })
    };
    if unchanged {
        return Ok(changes);
    }
    tx.set_orders(current.id, &orders, by, now).await?;
    let has = tx.orders_of(&[current.id]).await?.remove(&current.id);
    let recorded = list_changed(had.as_ref(), has.as_ref(), changes.clone());
    if recorded == changes {
        // The same orders, kept: no record takes any along from now on.
        return Ok(changes.set("orders_kept", true));
    }
    Ok(recorded)
}
